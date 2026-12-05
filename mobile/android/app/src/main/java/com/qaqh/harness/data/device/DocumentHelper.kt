package com.qaqh.harness.data.device

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.pdf.PdfRenderer
import android.net.Uri
import android.os.ParcelFileDescriptor
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.util.zip.ZipInputStream
import javax.xml.parsers.DocumentBuilderFactory
import kotlin.math.min
import kotlin.math.roundToInt

/**
 * Android 轻量文档解析助手（零第三方重型库、零存储权限、不落盘）：
 * - PDF：用系统原生 PdfRenderer 将前若干页渲染为白底 JPEG/PNG 字节，直接走多模态视觉理解（扫描件也能看懂）
 * - DOCX：用标准库 ZipInputStream + XmlPullParser 直接提取 word/document.xml 段落纯文本
 */
object DocumentHelper {

    private const val MAX_PDF_PAGES = 4
    private const val TARGET_RENDER_WIDTH_PX = 1280
    private const val MAX_DOCX_CHARS = 32_768

    /** 将 PDF 文件前 [maxPages] 页渲染为 PNG 字节列表（不写入磁盘）。 */
    fun renderPdfPagesToPng(
        context: Context,
        uri: Uri,
        maxPages: Int = MAX_PDF_PAGES,
    ): List<ByteArray> {
        val pfd: ParcelFileDescriptor = context.contentResolver.openFileDescriptor(uri, "r")
            ?: return emptyList()
        return pfd.use { fd ->
            PdfRenderer(fd).use { renderer ->
                val count = min(renderer.pageCount, maxPages)
                val out = ArrayList<ByteArray>(count)
                for (i in 0 until count) {
                    renderer.openPage(i).use { page ->
                        val scale = if (page.width > 0) {
                            (TARGET_RENDER_WIDTH_PX.toFloat() / page.width.toFloat()).coerceIn(1f, 2.5f)
                        } else {
                            1.5f
                        }
                        val width = (page.width * scale).roundToInt().coerceAtLeast(1)
                        val height = (page.height * scale).roundToInt().coerceAtLeast(1)
                        val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
                        try {
                            Canvas(bitmap).drawColor(Color.WHITE)
                            page.render(bitmap, null, null, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY)
                            val bos = ByteArrayOutputStream()
                            bitmap.compress(Bitmap.CompressFormat.PNG, 100, bos)
                            out += bos.toByteArray()
                        } finally {
                            bitmap.recycle()
                        }
                    }
                }
                out
            }
        }
    }

    /** 从 .docx 字节流中提取正文段落文本（纯内存解析，支持单元测试）。 */
    fun extractDocxText(docxBytes: ByteArray): String? {
        return runCatching {
            ZipInputStream(ByteArrayInputStream(docxBytes)).use { zis ->
                var entry = zis.nextEntry
                while (entry != null) {
                    if (entry.name == "word/document.xml") {
                        return@use parseWordXml(zis.readBytes())
                    }
                    entry = zis.nextEntry
                }
                null
            }
        }.getOrNull()
    }

    private fun parseWordXml(xmlBytes: ByteArray): String {
        val factory = DocumentBuilderFactory.newInstance().apply {
            isNamespaceAware = false
        }
        val doc = factory.newDocumentBuilder().parse(ByteArrayInputStream(xmlBytes))
        val sb = StringBuilder()
        val paragraphs = doc.getElementsByTagName("w:p")
        for (i in 0 until paragraphs.length) {
            if (sb.length >= MAX_DOCX_CHARS) break
            val text = paragraphs.item(i)?.textContent?.trim().orEmpty()
            if (text.isNotEmpty()) {
                if (sb.isNotEmpty()) sb.append('\n')
                sb.append(text)
            }
        }
        return sb.toString().take(MAX_DOCX_CHARS).trim()
    }

    fun isPdf(displayName: String, mimeType: String?): Boolean =
        mimeType.equals("application/pdf", ignoreCase = true) ||
            displayName.endsWith(".pdf", ignoreCase = true)

    fun isDocx(displayName: String, mimeType: String?): Boolean =
        mimeType.equals(
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            ignoreCase = true,
        ) || displayName.endsWith(".docx", ignoreCase = true)
}
