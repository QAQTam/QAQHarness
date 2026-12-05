package com.qaqh.harness.ui.settings

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.DeleteOutline
import androidx.compose.material.icons.outlined.Edit
import androidx.compose.material.icons.outlined.Key
import androidx.compose.material.icons.outlined.Refresh
import androidx.compose.material.icons.outlined.StarOutline
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.qaqh.harness.connection.ConnectionService
import com.qaqh.harness.data.core.CoreJson
import com.qaqh.harness.ui.theme.QaqhTheme
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

private data class ProviderItem(
    val id: String,
    val name: String,
    val baseUrl: String,
    val wire: String,
)

private data class ProviderPreset(
    val id: String,
    val label: String,
    val baseUrl: String,
    val wire: String,
    val defaultModel: String,
)

private val BUILTIN_PRESETS = listOf(
    ProviderPreset("openai", "OpenAI", "https://api.openai.com/v1", "responses", "gpt-5"),
    ProviderPreset("anthropic", "Anthropic", "https://api.anthropic.com", "messages", "claude-sonnet-4-5"),
    ProviderPreset("gemini", "Gemini", "https://generativelanguage.googleapis.com", "gemini", "gemini-2.5-pro"),
    ProviderPreset("deepseek", "DeepSeek", "https://api.deepseek.com", "chat", "deepseek-chat"),
    ProviderPreset("custom", "自定义", "https://", "chat", ""),
)

private val WIRE_OPTIONS = listOf("chat", "responses", "messages", "gemini")

@Composable
internal fun ProviderSettingsSection() {
    val scope = rememberCoroutineScope()
    var loading by remember { mutableStateOf(true) }
    var revision by remember { mutableStateOf(0uL) }
    var providers by remember { mutableStateOf<List<ProviderItem>>(emptyList()) }
    var errorMsg by remember { mutableStateOf<String?>(null) }
    var statusMsg by remember { mutableStateOf<String?>(null) }

    var editingItem by remember { mutableStateOf<ProviderItem?>(null) }
    var showEditor by remember { mutableStateOf(false) }
    var defaultModelTarget by remember { mutableStateOf<ProviderItem?>(null) }

    fun refresh() {
        scope.launch {
            loading = true
            errorMsg = null
            try {
                val snap = ConnectionService.listProviders()
                if (snap == null) {
                    errorMsg = "本地内核尚未就绪"
                } else {
                    revision = snap.revision
                    providers = parseProviderItems(snap.rawJson)
                }
            } catch (e: Exception) {
                errorMsg = e.message ?: "读取服务商失败"
            } finally {
                loading = false
            }
        }
    }

    LaunchedEffect(Unit) { refresh() }

    Column(Modifier.padding(horizontal = 16.dp, vertical = 6.dp)) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(start = 4.dp, bottom = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(
                "模型与服务商",
                style = MaterialTheme.typography.labelLarge,
                color = MaterialTheme.colorScheme.primary,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                IconButton(onClick = { refresh() }, modifier = Modifier.size(32.dp)) {
                    Icon(Icons.Outlined.Refresh, contentDescription = "刷新", modifier = Modifier.size(18.dp))
                }
                FilledTonalButton(
                    onClick = {
                        editingItem = null
                        showEditor = true
                    },
                ) {
                    Icon(Icons.Outlined.Add, contentDescription = null, modifier = Modifier.size(16.dp))
                    Spacer(Modifier.size(4.dp))
                    Text("添加")
                }
            }
        }

        Surface(
            shape = MaterialTheme.shapes.large,
            color = MaterialTheme.colorScheme.surfaceContainerLow,
            modifier = Modifier.fillMaxWidth(),
        ) {
            Column(Modifier.padding(horizontal = 16.dp, vertical = 10.dp)) {
                errorMsg?.let { err ->
                    Text(
                        err,
                        style = MaterialTheme.typography.bodySmall,
                        color = QaqhTheme.colors.error,
                        modifier = Modifier.padding(bottom = 8.dp),
                    )
                }
                statusMsg?.let { ok ->
                    Text(
                        ok,
                        style = MaterialTheme.typography.bodySmall,
                        color = QaqhTheme.colors.success,
                        modifier = Modifier.padding(bottom = 8.dp),
                    )
                }

                if (loading && providers.isEmpty()) {
                    Text(
                        "正在读取本地服务商配置…",
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.padding(vertical = 8.dp),
                    )
                } else if (providers.isEmpty()) {
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(vertical = 8.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                            Icon(
                                Icons.Outlined.Key,
                                contentDescription = null,
                                tint = MaterialTheme.colorScheme.primary,
                                modifier = Modifier.size(20.dp),
                            )
                            Text(
                                "尚未配置模型服务商",
                                style = MaterialTheme.typography.bodyLarge,
                            )
                        }
                        Text(
                            "配置 OpenAI、Anthropic、Gemini、DeepSeek 或任意兼容端点后，即可在手机本地直接发起对话。",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Button(
                            onClick = {
                                editingItem = null
                                showEditor = true
                            },
                        ) {
                            Text("配置第一个服务商")
                        }
                    }
                } else {
                    providers.forEachIndexed { index, item ->
                        if (index > 0) {
                            HorizontalDivider(
                                color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f),
                            )
                        }
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(vertical = 8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Column(Modifier.weight(1f)) {
                                Text(
                                    "${item.name} (${item.id})",
                                    style = MaterialTheme.typography.bodyLarge,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                Text(
                                    "${item.wire} · ${item.baseUrl}",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            IconButton(
                                onClick = { defaultModelTarget = item },
                                modifier = Modifier.size(36.dp),
                            ) {
                                Icon(
                                    Icons.Outlined.StarOutline,
                                    contentDescription = "设为默认模型",
                                    modifier = Modifier.size(18.dp),
                                )
                            }
                            IconButton(
                                onClick = {
                                    editingItem = item
                                    showEditor = true
                                },
                                modifier = Modifier.size(36.dp),
                            ) {
                                Icon(
                                    Icons.Outlined.Edit,
                                    contentDescription = "编辑",
                                    modifier = Modifier.size(18.dp),
                                )
                            }
                            IconButton(
                                onClick = {
                                    scope.launch {
                                        errorMsg = null
                                        statusMsg = null
                                        try {
                                            ConnectionService.deleteProvider(item.id, revision)
                                            statusMsg = "已删除 ${item.name}"
                                            refresh()
                                        } catch (e: Exception) {
                                            errorMsg = e.message ?: "删除失败"
                                        }
                                    }
                                },
                                modifier = Modifier.size(36.dp),
                            ) {
                                Icon(
                                    Icons.Outlined.DeleteOutline,
                                    contentDescription = "删除",
                                    tint = MaterialTheme.colorScheme.error,
                                    modifier = Modifier.size(18.dp),
                                )
                            }
                        }
                    }
                }
            }
        }
    }

    if (showEditor) {
        ProviderEditorDialog(
            initial = editingItem,
            onDismiss = { showEditor = false },
            onSave = { id, name, baseUrl, wire, apiKey, defaultModel ->
                scope.launch {
                    errorMsg = null
                    statusMsg = null
                    try {
                        val dtoJson = buildProviderUpsertJson(
                            id = id,
                            name = name,
                            baseUrl = baseUrl,
                            wire = wire,
                            apiKey = apiKey,
                        )
                        ConnectionService.upsertProvider(dtoJson, revision)
                        val refreshed = ConnectionService.listProviders()
                        if (refreshed != null) {
                            revision = refreshed.revision
                            providers = parseProviderItems(refreshed.rawJson)
                        }
                        if (defaultModel.isNotBlank()) {
                            val modelId = defaultModel.trim()
                            ConnectionService.upsertProviderModel(
                                id,
                                buildModelDefJson(modelId),
                                revision,
                            )
                            val afterModel = ConnectionService.listProviders()
                            if (afterModel != null) {
                                revision = afterModel.revision
                                providers = parseProviderItems(afterModel.rawJson)
                            }
                            ConnectionService.setDefaultModel(id, modelId, revision)
                            val afterDefault = ConnectionService.listProviders()
                            if (afterDefault != null) {
                                revision = afterDefault.revision
                            }
                        }
                        statusMsg = if (defaultModel.isNotBlank()) {
                            "已保存 $name 并设默认模型为 ${defaultModel.trim()}"
                        } else {
                            "已保存服务商 $name"
                        }
                        showEditor = false
                    } catch (e: Exception) {
                        errorMsg = e.message ?: "保存服务商失败"
                        showEditor = false
                    }
                }
            },
        )
    }

    defaultModelTarget?.let { target ->
        DefaultModelDialog(
            provider = target,
            onDismiss = { defaultModelTarget = null },
            onConfirm = { modelId ->
                scope.launch {
                    errorMsg = null
                    statusMsg = null
                    try {
                        val trimmedModel = modelId.trim()
                        ConnectionService.upsertProviderModel(
                            target.id,
                            buildModelDefJson(trimmedModel),
                            revision,
                        )
                        val afterModel = ConnectionService.listProviders()
                        if (afterModel != null) {
                            revision = afterModel.revision
                        }
                        ConnectionService.setDefaultModel(target.id, trimmedModel, revision)
                        statusMsg = "已注册并设默认模型：${target.id} / $trimmedModel"
                        defaultModelTarget = null
                        refresh()
                    } catch (e: Exception) {
                        errorMsg = e.message ?: "设置默认模型失败"
                        defaultModelTarget = null
                    }
                }
            },
        )
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ProviderEditorDialog(
    initial: ProviderItem?,
    onDismiss: () -> Unit,
    onSave: (id: String, name: String, baseUrl: String, wire: String, apiKey: String, defaultModel: String) -> Unit,
) {
    var id by remember(initial) { mutableStateOf(initial?.id ?: "openai") }
    var name by remember(initial) { mutableStateOf(initial?.name ?: "OpenAI") }
    var baseUrl by remember(initial) { mutableStateOf(initial?.baseUrl ?: "https://api.openai.com/v1") }
    var wire by remember(initial) { mutableStateOf(initial?.wire ?: "responses") }
    var apiKey by remember(initial) { mutableStateOf("") }
    var defaultModel by remember(initial) { mutableStateOf(if (initial == null) "gpt-5" else "") }
    var localError by remember { mutableStateOf<String?>(null) }

    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(if (initial == null) "添加模型服务商" else "编辑服务商：${initial.id}") },
        text = {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                if (initial == null) {
                    Text("快速预设", style = MaterialTheme.typography.labelMedium)
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        BUILTIN_PRESETS.forEach { preset ->
                            FilterChip(
                                selected = id == preset.id,
                                onClick = {
                                    id = preset.id
                                    name = preset.label
                                    baseUrl = preset.baseUrl
                                    wire = preset.wire
                                    defaultModel = preset.defaultModel
                                },
                                label = { Text(preset.label) },
                            )
                        }
                    }
                }
                OutlinedTextField(
                    value = id,
                    onValueChange = { id = it },
                    enabled = initial == null,
                    label = { Text("服务商 ID（英文标识）") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = name,
                    onValueChange = { name = it },
                    label = { Text("显示名称") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                Text("协议类型 (wire)", style = MaterialTheme.typography.labelMedium)
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    WIRE_OPTIONS.forEach { option ->
                        FilterChip(
                            selected = wire == option,
                            onClick = { wire = option },
                            label = { Text(option) },
                        )
                    }
                }
                OutlinedTextField(
                    value = baseUrl,
                    onValueChange = { baseUrl = it },
                    label = { Text("Base URL") },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = apiKey,
                    onValueChange = { apiKey = it },
                    label = { Text(if (initial == null) "API Key" else "API Key（留空保持不变）") },
                    singleLine = true,
                    visualTransformation = PasswordVisualTransformation(),
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = defaultModel,
                    onValueChange = { defaultModel = it },
                    label = { Text("设为默认模型 ID（可选）") },
                    placeholder = { Text("例如 gpt-5 / deepseek-chat / gemini-2.5-pro") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                localError?.let {
                    Text(it, style = MaterialTheme.typography.bodySmall, color = QaqhTheme.colors.error)
                }
            }
        },
        confirmButton = {
            Button(
                onClick = {
                    val trimmedId = id.trim()
                    val trimmedName = name.trim()
                    val trimmedUrl = baseUrl.trim()
                    if (trimmedId.isEmpty() || trimmedName.isEmpty() || trimmedUrl.isEmpty()) {
                        localError = "ID、名称与 Base URL 不能为空"
                        return@Button
                    }
                    onSave(trimmedId, trimmedName, trimmedUrl, wire, apiKey.trim(), defaultModel.trim())
                },
            ) {
                Text("保存")
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text("取消") }
        },
    )
}

@Composable
private fun DefaultModelDialog(
    provider: ProviderItem,
    onDismiss: () -> Unit,
    onConfirm: (String) -> Unit,
) {
    var modelId by remember {
        mutableStateOf(
            BUILTIN_PRESETS.firstOrNull { it.id == provider.id }?.defaultModel ?: "",
        )
    }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("设置默认模型（${provider.name}）") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(
                    "输入该服务商下的模型 ID，新会话将默认使用此模型。",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Spacer(Modifier.height(2.dp))
                OutlinedTextField(
                    value = modelId,
                    onValueChange = { modelId = it },
                    label = { Text("模型 ID") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        },
        confirmButton = {
            Button(
                enabled = modelId.trim().isNotEmpty(),
                onClick = { onConfirm(modelId.trim()) },
            ) {
                Text("设为默认")
            }
        },
        dismissButton = {
            OutlinedButton(onClick = onDismiss) { Text("取消") }
        },
    )
}

private fun parseProviderItems(rawJson: String): List<ProviderItem> {
    val root = runCatching { CoreJson.parseToJsonElement(rawJson) }.getOrNull() as? JsonObject
        ?: return emptyList()
    val providersObj = root["providers"] as? JsonObject ?: return emptyList()
    return providersObj.entries.mapNotNull { (id, value) ->
        val obj = value as? JsonObject ?: return@mapNotNull null
        val name = (obj["name"] as? JsonPrimitive)?.content ?: id
        val baseUrl = (obj["base_url"] as? JsonPrimitive)?.content ?: ""
        val wire = (obj["wire"] as? JsonPrimitive)?.content ?: "chat"
        ProviderItem(id = id, name = name, baseUrl = baseUrl, wire = wire)
    }.sortedBy { it.id }
}

private fun buildModelDefJson(modelId: String): String = buildJsonObject {
    put("id", modelId)
    put("display_name", modelId)
    put("context_window", 128000)
    put("max_output_tokens", 8192)
    put(
        "capabilities",
        buildJsonObject {
            put("tool_calls", true)
            put("image_input", true)
        },
    )
}.toString()

private fun buildProviderUpsertJson(
    id: String,
    name: String,
    baseUrl: String,
    wire: String,
    apiKey: String,
): String = buildJsonObject {
    put("id", id)
    put("name", name)
    put("base_url", baseUrl)
    put("wire", wire)
    put("credential", "api_key")
    put("headers", buildJsonObject {})
    put("compat", JsonNull)
    put(
        "api_key",
        if (apiKey.isNotEmpty()) {
            buildJsonObject {
                put("operation", "set")
                put("value", apiKey)
            }
        } else {
            buildJsonObject { put("operation", "keep") }
        },
    )
}.toString()
