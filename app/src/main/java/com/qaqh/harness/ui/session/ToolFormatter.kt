package com.qaqh.harness.ui.session

import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.HelpOutline
import androidx.compose.material.icons.outlined.AutoAwesome
import androidx.compose.material.icons.outlined.Build
import androidx.compose.material.icons.outlined.Checklist
import androidx.compose.material.icons.outlined.DeleteOutline
import androidx.compose.material.icons.outlined.Description
import androidx.compose.material.icons.outlined.EditNote
import androidx.compose.material.icons.outlined.Image
import androidx.compose.material.icons.outlined.Psychology
import androidx.compose.material.icons.outlined.Public
import androidx.compose.material.icons.outlined.Search
import androidx.compose.material.icons.outlined.Terminal
import androidx.compose.ui.graphics.vector.ImageVector
import com.qaqh.harness.data.core.CoreJson
import com.qaqh.harness.data.ringing.model.TimelineBlock
import com.qaqh.harness.data.ringing.model.TimelineTool
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * 工具卡片数据清洗（对齐 TUI ui/v2/adapter.rs + transcript.rs 的策略）：
 * - 标题 = 动词 + typed display.header 正文（shell.command / path / query）；
 *   header 缺席回退 summary，但 JSON 形摘要一律拒收（isJsonLike）；
 *   **永远不用 args_json 做标题**（todo 家族除外，尚未实装）。
 * - 正文 = typed body（shell.output/text/streams）→ output → progress；
 *   清洗管线 = 剥 ANSI → CRLF/\r 覆盖折叠 → 剔控制字符（保留 \n \t）。
 * - 失败：头部 "失败 (exit N)"，理由全文只出现在正文一次。
 */
object ToolFormatter {

    // ---------- 清洗管线（TUI sanitize_text / normalize_cr 等价物） ----------

    private val ANSI = Regex("\u001B\\[[0-9;?]*[ -/]*[@-~]|\u001B[@-_]")

    /** 剥 ANSI 转义 → CRLF/\r 覆盖折叠（行内取最后非空段，apt/spinner 行）→ 剔控制字符。 */
    fun sanitize(text: String): String {
        var s = text.replace(ANSI, "")
        s = s.split('\n').joinToString("\n") { line ->
            if ('\r' !in line) line else line.split('\r').lastOrNull { it.isNotBlank() } ?: ""
        }
        return s.filter { it == '\n' || it == '\t' || !it.isISOControl() }
    }

    /** 摘要防 JSON 污染：命中 `{`/`[` 前缀即判为 JSON 形，拒收（TUI is_json_like_summary）。 */
    fun isJsonLike(text: String?): Boolean {
        val t = text?.trim() ?: return true
        return t.isEmpty() || t.startsWith("{") || t.startsWith("[")
    }

    // ---------- 实时单行工作摘要（动词 + 名词） ----------

    /** 将进行中的过程块投影为单行摘要：如“正在思考”、“正在读取 xxx”、“正在创建待办”。 */
    fun liveSummary(block: TimelineBlock): String? = when (block.kind) {
        "reasoning" -> "正在思考"
        "tool" -> block.tool?.let(::liveToolSummary)
        else -> null
    }

    /** 实时摘要语义图标 Token（替代纯文字辨识）。 */
    fun liveIcon(block: TimelineBlock): ImageVector {
        if (block.kind == "reasoning") return Icons.Outlined.Psychology
        return when (block.tool?.name?.lowercase()) {
            "exec", "exec_command", "write_stdin", "shell", "bash", "run" -> Icons.Outlined.Terminal
            "read", "read_file" -> Icons.Outlined.Description
            "read_image" -> Icons.Outlined.Image
            "grep", "search", "grep_search", "glob", "ls", "find", "list_dir", "find_by_name", "tool_search" ->
                Icons.Outlined.Search
            "write", "write_file", "edit", "edit_file", "apply_patch", "confirm_apply", "copy_range" ->
                Icons.Outlined.EditNote
            "delete" -> Icons.Outlined.DeleteOutline
            "todo_write", "todo_update", "todo_list" -> Icons.Outlined.Checklist
            "web_fetch" -> Icons.Outlined.Public
            "ask" -> Icons.AutoMirrored.Outlined.HelpOutline
            "visualize", "skill_activate", "skill_list", "skill_resource" -> Icons.Outlined.AutoAwesome
            else -> Icons.Outlined.Build
        }
    }

    private fun liveToolSummary(tool: TimelineTool): String {
        val name = tool.name?.lowercase()
        val failed = tool.state == "failed" || tool.failure != null
        when (name) {
            "todo_write", "todo_list" -> return when {
                failed -> "创建待办失败"
                tool.state == "cancelled" -> "已取消创建待办"
                else -> "正在创建待办"
            }
            "todo_update" -> return when {
                failed -> "更新待办失败"
                tool.state == "cancelled" -> "已取消更新待办"
                else -> "正在更新待办"
            }
            "write_stdin" -> return when {
                failed -> "终端交互失败"
                tool.state == "cancelled" -> "已取消终端交互"
                else -> "正在等待命令执行"
            }
        }
        val head = header(tool)
        val rest = head.rest?.takeIf { it.isNotBlank() }
        if (failed) return rest?.let { "执行失败：$it" } ?: "执行失败"
        if (tool.state == "cancelled") return rest?.let { "已取消：$it" } ?: "已取消"
        if (tool.state == "backgrounded") return rest?.let { "已转后台：$it" } ?: "已转后台"
        val actionVerb = verb(tool.copy(state = "running", failure = null), tool.display?.header)
        return if (rest != null) "正在$actionVerb $rest" else "正在$actionVerb"
    }

    // ---------- 标题：动词 + 正文 ----------

    data class Header(val verb: String, val rest: String?, val failed: Boolean, val exitCode: Int?)

    fun header(tool: TimelineTool): Header {
        val failed = tool.state == "failed" || tool.failure != null
        val display = tool.display
        val h = display?.header
        val typedRest = when {
            h == null -> null
            h.str("kind") == "shell" -> h.str("command")
            h.str("kind") == "path" -> shortenPath(h.str("path") ?: "")
            h.str("kind") == "query" -> listOfNotNull(h.str("query"), h.str("scope")?.let { " · $it" }).joinToString("")
            else -> h.str("label")
        }?.takeIf { it.isNotBlank() }

        // 摘要回退链：display.summary → tool.summary（JSON 形拒收）→ v3/v4 argsJson 结构化摘要
        val summaryRest = listOfNotNull(display?.summary, tool.summary)
            .firstOrNull { !isJsonLike(it) }
        val argsRest = if (typedRest == null && summaryRest == null) argsSummary(tool) else null

        return Header(
            verb = verb(tool, h),
            rest = (typedRest ?: summaryRest ?: argsRest)?.let(::sanitize)?.replace('\n', ' ')?.trim(),
            failed = failed,
            exitCode = tool.exitCode ?: typedBodyField(tool, "exit_code"),
        )
    }

    /** 从 v3/v4 `args_json` 提取单行目标摘要（path/command/pattern），不暴露整段 JSON。 */
    private fun argsSummary(tool: TimelineTool): String? {
        val raw = tool.argsJson?.takeIf { it.isNotBlank() } ?: return null
        val obj = runCatching { CoreJson.parseToJsonElement(raw) as? JsonObject }.getOrNull() ?: return null
        val cmd = obj.str("command") ?: obj.str("cmd")
        if (!cmd.isNullOrBlank()) return cmd
        val path = obj.str("path") ?: obj.str("file_path") ?: obj.str("target_file") ?: obj.str("file")
        val query = obj.str("pattern") ?: obj.str("query")
        if (!query.isNullOrBlank()) {
            return if (!path.isNullOrBlank()) "$query · ${shortenPath(path)}" else query
        }
        if (!path.isNullOrBlank()) return shortenPath(path)
        return obj.str("name") ?: obj.str("skill") ?: obj.str("objective")
    }

    private fun verb(tool: TimelineTool, h: JsonObject?): String {
        val failed = tool.state == "failed" || tool.failure != null
        if (failed) return "失败"
        if (tool.state == "cancelled") return "已取消"
        if (tool.state == "backgrounded") return "已转后台"
        val op = h?.str("kind")?.let { if (it == "path") h.str("op") else null }
        return when (op) {
            "edit" -> "编辑"
            "write" -> "写入"
            "patch" -> "补丁"
            "delete" -> "删除"
            else -> verbByFamily(tool.name?.lowercase())
        }
    }

    private fun verbByFamily(name: String?): String = when (name) {
        "exec", "exec_command", "shell", "bash", "run" -> "运行"
        "write_stdin" -> "操作终端"
        "read", "read_file", "read_image" -> "读取"
        "grep", "search", "grep_search", "tool_search" -> "搜索"
        "glob", "ls", "find", "list_dir", "find_by_name" -> "查找"
        "write", "write_file" -> "写入"
        "edit", "edit_file", "apply_patch", "confirm_apply" -> "编辑"
        "delete" -> "删除"
        "copy_range" -> "复制"
        "web_fetch" -> "获取网页"
        "ask" -> "询问"
        "visualize" -> "生成视图"
        "handoff" -> "交接会话"
        "todo_write", "todo_update", "todo_list" -> "更新计划"
        // 工具系统现代化后 skills 拆分为三个独立工具（qaqh-tool-core tool_capabilities）
        "skill_activate" -> "启用技能"
        "skill_list" -> "列出技能"
        "skill_resource" -> "读取技能资源"
        else -> name?.replace('_', ' ')?.replaceFirstChar { it.uppercase() } ?: "工具"
    }

    /** 头部路径缩短：长 token 中段省略（保留头 1/3 + 尾 2/3，头见树尾见文件名；TUI elide_middle）。 */
    fun shortenPath(path: String, budget: Int = 48): String {
        val p = path.replace('\\', '/')
        val home = System.getProperty("user.home")
        val shortened = if (!home.isNullOrBlank() && p.startsWith(home)) "~" + p.substring(home.length) else p
        if (shortened.length <= budget) return shortened
        val head = shortened.substring(0, budget / 3)
        val tail = shortened.substring(shortened.length - budget * 2 / 3)
        return "$head…$tail"
    }

    // ---------- 正文 ----------

    /** typed body → output → progress；结果已 sanitize。 */
    fun body(tool: TimelineTool): String? {
        val b = tool.display?.body
        val typed = when (b?.str("kind")) {
            "shell" -> b.str("output")
            "text" -> b.str("text")
            "streams" -> listOfNotNull(
                b.str("stdout")?.takeIf { it.isNotBlank() },
                b.str("stderr")?.takeIf { it.isNotBlank() }?.let { "[stderr]\n$it" },
            ).joinToString("\n").takeIf { it.isNotBlank() }
            else -> null
        }
        val raw = typed
            ?: tool.output?.takeIf { it.isNotBlank() }
            ?: tool.progress.takeIf { it.isNotBlank() }
            ?: return null
        return sanitize(raw)
    }

    /** 折叠预览：流式/输出取尾部（结论在最后），返回 (可见行, 隐藏行数)。 */
    fun previewTail(text: String, maxLines: Int = 3): Pair<List<String>, Int> {
        val lines = text.split('\n').filter { it.isNotBlank() }
        if (lines.size <= maxLines) return lines to 0
        return lines.takeLast(maxLines) to (lines.size - maxLines)
    }

    fun elapsedLabel(tool: TimelineTool): String? {
        val ms = tool.display?.metrics?.elapsedMs ?: return null
        return when {
            ms < 10_000 -> "%.1fs".format(ms / 1000.0)
            ms < 60_000 -> "${ms / 1000}s"
            else -> "${ms / 60_000}m${String.format("%02d", ms % 60_000 / 1000)}s"
        }
    }

    /** 统一 diff（文件变更类工具）：顶层 diff 或 typed body 的 unified。 */
    fun diff(tool: TimelineTool): String? {
        tool.diff?.takeIf { it.isNotBlank() }?.let { return it }
        val b = tool.display?.body ?: return null
        return if (b.str("kind") == "diff") b.str("unified") else null
    }

    private fun typedBodyField(tool: TimelineTool, key: String): Int? =
        (tool.display?.body?.get(key) as? JsonPrimitive)?.content?.toIntOrNull()

    private fun JsonObject.str(key: String): String? =
        (this[key] as? JsonPrimitive)?.content
}
