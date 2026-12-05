package com.qaqh.harness.data.device

import android.content.Context
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.RectF
import android.net.Uri
import android.os.Bundle
import android.os.CancellationSignal
import android.os.ParcelFileDescriptor
import android.print.PageRange
import android.print.PrintAttributes
import android.print.PrintDocumentAdapter
import android.print.PrintDocumentInfo
import android.print.PrintManager
import android.print.pdf.PrintedPdfDocument
import android.text.Layout
import android.text.StaticLayout
import android.text.TextPaint
import java.io.FileOutputStream
import kotlin.math.min

/**
 * Android 原生系统打印助手（基于 PrintManager / Mopria / Wi-Fi 打印机）：
 * - 零 Root、零存储权限、无需任何打印机厂商专属 SDK；
 * - 支持一键打印 PDF 文件、照片/扫描图、以及大字排版纯文本（方便长辈直接点“打印”出纸）。
 */
object AndroidPrintHelper {

    fun printPdfUri(context: Context, uri: Uri, jobName: String): ActionResult {
        val pm = context.getSystemService(Context.PRINT_SERVICE) as? PrintManager
            ?: return ActionResult.Error("当前设备不支持系统打印服务")
        val adapter = object : PrintDocumentAdapter() {
            override fun onLayout(
                oldAttributes: PrintAttributes?,
                newAttributes: PrintAttributes,
                cancellationSignal: CancellationSignal?,
                callback: LayoutResultCallback,
                extras: Bundle?,
            ) {
                if (cancellationSignal?.isCanceled == true) {
                    callback.onLayoutCancelled()
                    return
                }
                val info = PrintDocumentInfo.Builder(jobName.ifBlank { "document.pdf" })
                    .setContentType(PrintDocumentInfo.CONTENT_TYPE_DOCUMENT)
                    .setPageCount(PrintDocumentInfo.PAGE_COUNT_UNKNOWN)
                    .build()
                callback.onLayoutFinished(info, true)
            }

            override fun onWrite(
                pages: Array<out PageRange>,
                destination: ParcelFileDescriptor,
                cancellationSignal: CancellationSignal?,
                callback: WriteResultCallback,
            ) {
                runCatching {
                    context.contentResolver.openInputStream(uri)?.use { input ->
                        FileOutputStream(destination.fileDescriptor).use { output ->
                            val buf = ByteArray(16 * 1024)
                            while (true) {
                                if (cancellationSignal?.isCanceled == true) {
                                    callback.onWriteCancelled()
                                    return
                                }
                                val read = input.read(buf)
                                if (read <= 0) break
                                output.write(buf, 0, read)
                            }
                            output.flush()
                        }
                    } ?: error("无法读取所选 PDF")
                    callback.onWriteFinished(arrayOf(PageRange.ALL_PAGES))
                }.onFailure { e ->
                    callback.onWriteFailed(e.message ?: "写入打印数据失败")
                }
            }
        }
        return runCatching {
            pm.print(jobName.ifBlank { "QAQ 文档打印" }, adapter, PrintAttributes.Builder().build())
            ActionResult.Ok("已打开打印预览，点右上角“打印”即可出纸")
        }.getOrElse { e ->
            ActionResult.Error("调起打印失败：${e.message ?: e.javaClass.simpleName}")
        }
    }

    fun printImageUri(context: Context, uri: Uri, jobName: String): ActionResult {
        val pm = context.getSystemService(Context.PRINT_SERVICE) as? PrintManager
            ?: return ActionResult.Error("当前设备不支持系统打印服务")
        val adapter = object : PrintDocumentAdapter() {
            private var printAttrs: PrintAttributes = PrintAttributes.Builder().build()

            override fun onLayout(
                oldAttributes: PrintAttributes?,
                newAttributes: PrintAttributes,
                cancellationSignal: CancellationSignal?,
                callback: LayoutResultCallback,
                extras: Bundle?,
            ) {
                printAttrs = newAttributes
                if (cancellationSignal?.isCanceled == true) {
                    callback.onLayoutCancelled()
                    return
                }
                val info = PrintDocumentInfo.Builder(jobName.ifBlank { "photo.pdf" })
                    .setContentType(PrintDocumentInfo.CONTENT_TYPE_PHOTO)
                    .setPageCount(1)
                    .build()
                callback.onLayoutFinished(info, true)
            }

            override fun onWrite(
                pages: Array<out PageRange>,
                destination: ParcelFileDescriptor,
                cancellationSignal: CancellationSignal?,
                callback: WriteResultCallback,
            ) {
                runCatching {
                    val bitmap = context.contentResolver.openInputStream(uri)?.use {
                        BitmapFactory.decodeStream(it)
                    } ?: error("无法解码所选图片")
                    try {
                        val doc = PrintedPdfDocument(context, printAttrs)
                        try {
                            val page = doc.startPage(0)
                            val canvas: Canvas = page.canvas
                            canvas.drawColor(Color.WHITE)
                            val margin = 24f
                            val availW = (canvas.width - margin * 2).coerceAtLeast(1f)
                            val availH = (canvas.height - margin * 2).coerceAtLeast(1f)
                            val scale = min(availW / bitmap.width.toFloat(), availH / bitmap.height.toFloat())
                            val drawW = bitmap.width * scale
                            val drawH = bitmap.height * scale
                            val left = (canvas.width - drawW) / 2f
                            val top = (canvas.height - drawH) / 2f
                            val dst = RectF(left, top, left + drawW, top + drawH)
                            canvas.drawBitmap(bitmap, Rect(0, 0, bitmap.width, bitmap.height), dst, Paint(Paint.FILTER_BITMAP_FLAG))
                            doc.finishPage(page)
                            FileOutputStream(destination.fileDescriptor).use { out -> doc.writeTo(out) }
                        } finally {
                            doc.close()
                        }
                    } finally {
                        bitmap.recycle()
                    }
                    callback.onWriteFinished(arrayOf(PageRange.ALL_PAGES))
                }.onFailure { e ->
                    callback.onWriteFailed(e.message ?: "图片打印排版失败")
                }
            }
        }
        return runCatching {
            pm.print(jobName.ifBlank { "QAQ 图片打印" }, adapter, PrintAttributes.Builder().build())
            ActionResult.Ok("已打开图片打印预览，点“打印”即可出纸")
        }.getOrElse { e ->
            ActionResult.Error("调起图片打印失败：${e.message ?: e.javaClass.simpleName}")
        }
    }

    /** 将纯文本（或 .docx 提取的正文 / AI 整理结果）排成适合长辈阅读的大字 A4 PDF 并拉起系统打印。 */
    fun printPlainText(context: Context, title: String, content: String): ActionResult {
        val body = content.trim()
        if (body.isEmpty()) return ActionResult.Error("打印内容为空")
        val pm = context.getSystemService(Context.PRINT_SERVICE) as? PrintManager
            ?: return ActionResult.Error("当前设备不支持系统打印服务")
        val adapter = object : PrintDocumentAdapter() {
            private var printAttrs: PrintAttributes = PrintAttributes.Builder().build()

            override fun onLayout(
                oldAttributes: PrintAttributes?,
                newAttributes: PrintAttributes,
                cancellationSignal: CancellationSignal?,
                callback: LayoutResultCallback,
                extras: Bundle?,
            ) {
                printAttrs = newAttributes
                if (cancellationSignal?.isCanceled == true) {
                    callback.onLayoutCancelled()
                    return
                }
                val info = PrintDocumentInfo.Builder(title.ifBlank { "text.pdf" })
                    .setContentType(PrintDocumentInfo.CONTENT_TYPE_DOCUMENT)
                    .setPageCount(PrintDocumentInfo.PAGE_COUNT_UNKNOWN)
                    .build()
                callback.onLayoutFinished(info, true)
            }

            override fun onWrite(
                pages: Array<out PageRange>,
                destination: ParcelFileDescriptor,
                cancellationSignal: CancellationSignal?,
                callback: WriteResultCallback,
            ) {
                runCatching {
                    val doc = PrintedPdfDocument(context, printAttrs)
                    try {
                        val margin = 42f
                        val paint = TextPaint(Paint.ANTI_ALIAS_FLAG).apply {
                            color = Color.BLACK
                            textSize = 14f // 大号清晰印刷字体，长辈易读
                        }
                        val fullText = if (title.isNotBlank()) "$title\n\n$body" else body
                        val pageW = (printAttrs.mediaSize?.widthMils ?: 8268) * 72 / 1000
                        val pageH = (printAttrs.mediaSize?.heightMils ?: 11693) * 72 / 1000
                        val contentW = (pageW - (margin * 2).toInt()).coerceAtLeast(200)
                        val contentH = (pageH - (margin * 2).toInt()).coerceAtLeast(300)

                        val layout = StaticLayout.Builder
                            .obtain(fullText, 0, fullText.length, paint, contentW)
                            .setAlignment(Layout.Alignment.ALIGN_NORMAL)
                            .setLineSpacing(4f, 1.25f)
                            .build()

                        var startLine = 0
                        var pageIndex = 0
                        while (startLine < layout.lineCount) {
                            if (cancellationSignal?.isCanceled == true) {
                                callback.onWriteCancelled()
                                return
                            }
                            val startTop = layout.getLineTop(startLine)
                            var endLine = startLine
                            while (endLine + 1 < layout.lineCount &&
                                layout.getLineBottom(endLine + 1) - startTop <= contentH
                            ) {
                                endLine++
                            }
                            val page = doc.startPage(pageIndex++)
                            val canvas = page.canvas
                            canvas.drawColor(Color.WHITE)
                            canvas.save()
                            canvas.translate(margin, margin)
                            canvas.clipRect(0, 0, contentW, layout.getLineBottom(endLine) - startTop)
                            canvas.translate(0f, -startTop.toFloat())
                            layout.draw(canvas)
                            canvas.restore()
                            doc.finishPage(page)
                            startLine = endLine + 1
                        }
                        FileOutputStream(destination.fileDescriptor).use { out -> doc.writeTo(out) }
                    } finally {
                        doc.close()
                    }
                    callback.onWriteFinished(arrayOf(PageRange.ALL_PAGES))
                }.onFailure { e ->
                    callback.onWriteFailed(e.message ?: "文本打印排版失败")
                }
            }
        }
        return runCatching {
            pm.print(title.ifBlank { "QAQ 文字打印" }, adapter, PrintAttributes.Builder().build())
            ActionResult.Ok("已打开打印预览，点“打印”即可出纸")
        }.getOrElse { e ->
            ActionResult.Error("调起文字打印失败：${e.message ?: e.javaClass.simpleName}")
        }
    }
}
