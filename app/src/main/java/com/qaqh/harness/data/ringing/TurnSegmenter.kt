package com.qaqh.harness.data.ringing

import com.qaqh.harness.data.ringing.model.TimelineBlock
import com.qaqh.harness.data.ringing.model.TimelineTurn

/**
 * 单回合块投影器（对齐 qaqh-electron `webui/src/turn/segments.ts` 三条铁律）：
 * 1. 收尾/控制面工具（[CLOSING_TOOLS]）不剥夺前文作为最终回答的资格；
 * 2. 被后续工作跨越的 `text` 块，仅在属于短过场话术（[isBriefCommentary]）时收进过程态，
 *    超过 240 字或含代码块/标题/表格的实质性阶段结论保留外露；
 * 3. 回合已定稿（sealed）时，若末尾跟了普通工具导致无尾置正文，保底把最后一条 `text` 外露。
 */
object TurnSegmenter {

    private val CLOSING_TOOLS = setOf(
        "handoff",
        "todo",
        "todo_write",
        "todo_update",
        "todo_list",
        "visualize",
        "goal",
        "goal_set",
        "goal_update",
    )

    private val HEADING_RE = Regex("""^\s{0,3}#{1,6}\s""", RegexOption.MULTILINE)
    private val TABLE_RE = Regex("""\|.*\|.*\n\s*\|?\s*[-:]+""", RegexOption.MULTILINE)

    data class Projection(
        /** 主聊天流外露块（最终回答 + 实质性阶段结论 + notice）。 */
        val visibleBlocks: List<TimelineBlock>,
        /** 主聊天流外露块的 id 集合（供回合定稿裁剪复用）。 */
        val visibleBlockIds: Set<String>,
        /** 进行中最新活跃工作块（位于所有外露正文之后，用于单行实时摘要）。 */
        val activeWorkBlock: TimelineBlock?,
    )

    fun orderedBlocks(turn: TimelineTurn): List<TimelineBlock> =
        turn.rounds.sortedBy { it.roundNum }.flatMap { round -> round.blocks.sortedBy { it.blockOrder } }

    fun isProcessBlock(block: TimelineBlock): Boolean =
        block.kind == "reasoning" || (block.kind == "tool" && block.tool != null)

    /**
     * 判别被后续工作跨越的文本是否属于“短过场话术”：
     * - `null`（ContentRef 仍在下载或尚未填充）视为非短过场，避免定稿时误删大段正文；
     * - 仅 ≤240 字且无代码块、Markdown 标题、表格的过渡说明判定为过程旁白。
     */
    fun isBriefCommentary(text: String?): Boolean {
        if (text == null) return false
        val trimmed = text.trim()
        if (trimmed.isEmpty()) return true
        if (trimmed.length > 240) return false
        if ("```" in trimmed || "~~~" in trimmed) return false
        if (HEADING_RE.containsMatchIn(trimmed)) return false
        if (TABLE_RE.containsMatchIn(trimmed)) return false
        return true
    }

    fun project(turn: TimelineTurn, ordered: List<TimelineBlock> = orderedBlocks(turn)): Projection {
        if (ordered.isEmpty()) {
            return Projection(emptyList(), emptySet(), null)
        }

        var lastWorkIndex = -1
        for (i in ordered.indices.reversed()) {
            val block = ordered[i]
            if (block.kind == "reasoning") {
                lastWorkIndex = i
                break
            }
            if (block.kind == "tool" && block.tool?.name?.lowercase() !in CLOSING_TOOLS) {
                lastWorkIndex = i
                break
            }
        }

        var finalTextIndex = -1
        for (i in ordered.lastIndex downTo (lastWorkIndex + 1)) {
            if (ordered[i].kind == "text") {
                finalTextIndex = i
                break
            }
        }
        // 铁律 3：回合已定稿但末尾紧跟工具导致无尾置正文时，保底外露最后一条 text 块
        if (turn.sealed && finalTextIndex == -1) {
            for (i in ordered.indices.reversed()) {
                if (ordered[i].kind == "text") {
                    finalTextIndex = i
                    break
                }
            }
        }

        val visible = ArrayList<TimelineBlock>(ordered.size)
        val visibleIds = HashSet<String>(ordered.size)
        ordered.forEachIndexed { index, block ->
            val keepInChat = when (block.kind) {
                "notice" -> true
                "text" -> index == finalTextIndex || !isBriefCommentary(block.text)
                else -> false
            }
            if (keepInChat) {
                visible += block
                visibleIds += block.blockId
            }
        }

        val latest = ordered.lastOrNull()
        val activeWork = if (!turn.sealed && latest != null && latest.blockId !in visibleIds) {
            latest
        } else {
            null
        }

        return Projection(
            visibleBlocks = visible,
            visibleBlockIds = visibleIds,
            activeWorkBlock = activeWork,
        )
    }
}
