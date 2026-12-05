package com.qaqh.harness.data.device

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Build
import android.provider.DocumentsContract
import android.provider.MediaStore
import android.util.Base64
import androidx.core.content.ContextCompat
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import java.io.ByteArrayOutputStream
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicInteger

data class IndexedFile(
    val fileId: String,
    val uri: Uri,
    val displayName: String,
    val mimeType: String,
    val sizeBytes: Long,
    val modifiedAtMs: Long,
    val source: String,
)

/**
 * 移动端主动文件索引与读取中心（无 Root）：
 * - 持久化用户通过 SAF OpenDocumentTree 一次性授权的文件夹（如 Download / Download/WeiXin）；
 * - 结合 MediaStore.Images（授权后）按修改时间倒序列出最近文档与照片；
 * - 为模型分配短 file_id（f_1, f_2...），支持主动读取（文本/Word/照片/PDF首图）与一键打印。
 */
object AndroidFileStore {

    private const val PREFS_NAME = "qaqh_file_access"
    private const val KEY_TREE_URIS = "authorized_tree_uris"
    private const val MAX_INLINE_TEXT_CHARS = 24_000
    private const val MAX_PHOTO_EDGE_PX = 1280

    private val idCounter = AtomicInteger(0)
    private val indexById = ConcurrentHashMap<String, IndexedFile>()

    fun hasPhotoPermission(context: Context): Boolean {
        val perm = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            Manifest.permission.READ_MEDIA_IMAGES
        } else {
            Manifest.permission.READ_EXTERNAL_STORAGE
        }
        return ContextCompat.checkSelfPermission(context, perm) == PackageManager.PERMISSION_GRANTED
    }

    fun photoPermissionName(): String =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            Manifest.permission.READ_MEDIA_IMAGES
        } else {
            Manifest.permission.READ_EXTERNAL_STORAGE
        }

    /** 持久化保存用户选中的 SAF 目录树权限（重启手机不失效）。 */
    fun addAuthorizedFolder(context: Context, treeUri: Uri): Boolean = runCatching {
        context.contentResolver.takePersistableUriPermission(
            treeUri,
            Intent.FLAG_GRANT_READ_URI_PERMISSION,
        )
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val current = prefs.getStringSet(KEY_TREE_URIS, emptySet())?.toMutableSet() ?: mutableSetOf()
        current.add(treeUri.toString())
        prefs.edit().putStringSet(KEY_TREE_URIS, current).apply()
        true
    }.getOrDefault(false)

    fun authorizedFolderUris(context: Context): List<Uri> {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val saved = prefs.getStringSet(KEY_TREE_URIS, emptySet()).orEmpty()
        val persisted = context.contentResolver.persistedUriPermissions
            .filter { it.isReadPermission }
            .map { it.uri.toString() }
            .toSet()
        return saved.filter { it in persisted }.map { Uri.parse(it) }
    }

    fun authorizedFolderLabels(context: Context): List<String> =
        authorizedFolderUris(context).map { uri ->
            runCatching {
                DocumentsContract.getTreeDocumentId(uri).substringAfterLast(':').ifBlank { uri.lastPathSegment ?: "已授权目录" }
            }.getOrDefault("已授权目录")
        }

    fun listRecentFilesJson(
        context: Context,
        query: String = "",
        kind: String = "all",
        limit: Int = 12,
    ): String {
        val cap = limit.coerceIn(1, 30)
        val kindLower = kind.trim().lowercase()
        val wantDocs = kindLower != "photo"
        val wantPhotos = kindLower != "document"
        val qLower = query.trim().lowercase()

        val found = ArrayList<IndexedFile>()
        val trees = authorizedFolderUris(context)
        if (wantDocs) {
            for (treeUri in trees) {
                scanTree(context, treeUri, depth = 0, out = found)
            }
        }
        if (wantPhotos && hasPhotoPermission(context)) {
            scanRecentPhotos(context, limit = 30, out = found)
        }

        val filtered = found
            .filter { item ->
                val matchesKind = when (kindLower) {
                    "photo" -> item.mimeType.startsWith("image/")
                    "document" -> !item.mimeType.startsWith("image/")
                    else -> true
                }
                val matchesQuery = qLower.isEmpty() || item.displayName.lowercase().contains(qLower)
                matchesKind && matchesQuery
            }
            .sortedByDescending { it.modifiedAtMs }
            .take(cap)

        filtered.forEach { indexById[it.fileId] = it }

        val fmt = SimpleDateFormat("yyyy-MM-dd HH:mm", Locale.getDefault())
        return buildJsonObject {
            put("ok", true)
            put("authorized_folders", trees.size)
            put("photo_permission", hasPhotoPermission(context))
            put("count", filtered.size)
            if (filtered.isEmpty() && trees.isEmpty() && !hasPhotoPermission(context)) {
                put("hint", "尚未授权任何文档文件夹或相册权限，请先在工具页点“授权常用文档文件夹”或“开启相册读取权限”。")
            }
            put(
                "files",
                JsonArray(
                    filtered.map { f ->
                        buildJsonObject {
                            put("file_id", f.fileId)
                            put("name", f.displayName)
                            put("mime", f.mimeType)
                            put("size_bytes", f.sizeBytes)
                            put("modified_at", if (f.modifiedAtMs > 0) fmt.format(Date(f.modifiedAtMs)) else "")
                            put("source", f.source)
                        }
                    },
                ),
            )
        }.toString()
    }

    /** 读取指定 file_id：文本/Word 返回正文 JSON；照片或 PDF 首页返回 image_base64 供 Rust 封装为 ImageArtifact。 */
    fun readFileJson(context: Context, fileId: String): String {
        val entry = indexById[fileId.trim()]
            ?: return errorJson("未找到 file_id=$fileId，请先调用 android_list_recent_files 获取最新文件列表。")

        return runCatching {
            when {
                entry.mimeType.startsWith("image/") -> {
                    val b64 = encodeImageUriToPngBase64(context, entry.uri)
                        ?: return errorJson("无法解码照片：${entry.displayName}")
                    buildJsonObject {
                        put("ok", true)
                        put("kind", "image_base64")
                        put("mime", "image/png")
                        put("source", entry.displayName)
                        put("data", b64)
                    }.toString()
                }
                DocumentHelper.isPdf(entry.displayName, entry.mimeType) -> {
                    val pages = DocumentHelper.renderPdfPagesToPng(context, entry.uri, maxPages = 1)
                    val first = pages.firstOrNull()
                        ?: return errorJson("无法渲染 PDF 文档：${entry.displayName}")
                    val b64 = Base64.encodeToString(first, Base64.NO_WRAP)
                    buildJsonObject {
                        put("ok", true)
                        put("kind", "image_base64")
                        put("mime", "image/png")
                        put("source", "${entry.displayName} (第1页)")
                        put("data", b64)
                    }.toString()
                }
                DocumentHelper.isDocx(entry.displayName, entry.mimeType) -> {
                    val bytes = context.contentResolver.openInputStream(entry.uri)?.use { it.readBytes() }
                        ?: return errorJson("无法打开 Word 文档：${entry.displayName}")
                    val text = DocumentHelper.extractDocxText(bytes).orEmpty()
                    buildJsonObject {
                        put("ok", true)
                        put("name", entry.displayName)
                        put("text", text.take(MAX_INLINE_TEXT_CHARS))
                    }.toString()
                }
                else -> {
                    val bytes = context.contentResolver.openInputStream(entry.uri)?.use { it.readBytes() }
                        ?: return errorJson("无法读取文件：${entry.displayName}")
                    val text = bytes.toString(Charsets.UTF_8).take(MAX_INLINE_TEXT_CHARS)
                    buildJsonObject {
                        put("ok", true)
                        put("name", entry.displayName)
                        put("text", text)
                    }.toString()
                }
            }
        }.getOrElse { e ->
            errorJson("读取文件失败：${e.message ?: e.javaClass.simpleName}")
        }
    }

    /** 按 file_id 直接拉起系统打印预览（需在主线程调用）。 */
    fun printFile(context: Context, fileId: String): ActionResult {
        val entry = indexById[fileId.trim()]
            ?: return ActionResult.Error("未找到 file_id=$fileId，请先调用 android_list_recent_files。")
        return when {
            DocumentHelper.isPdf(entry.displayName, entry.mimeType) ->
                AndroidPrintHelper.printPdfUri(context, entry.uri, entry.displayName)
            entry.mimeType.startsWith("image/") ->
                AndroidPrintHelper.printImageUri(context, entry.uri, entry.displayName)
            DocumentHelper.isDocx(entry.displayName, entry.mimeType) -> {
                val text = runCatching {
                    context.contentResolver.openInputStream(entry.uri)?.use { it.readBytes() }
                        ?.let { DocumentHelper.extractDocxText(it) }
                }.getOrNull()
                if (text.isNullOrBlank()) ActionResult.Error("未能从 Word 文档提取到文字")
                else AndroidPrintHelper.printPlainText(context, entry.displayName, text)
            }
            else -> {
                val text = runCatching {
                    context.contentResolver.openInputStream(entry.uri)?.use { it.readBytes().toString(Charsets.UTF_8) }
                }.getOrNull()
                if (text.isNullOrBlank()) ActionResult.Error("暂不支持打印该文件格式：${entry.mimeType}")
                else AndroidPrintHelper.printPlainText(context, entry.displayName, text)
            }
        }
    }

    private fun scanTree(
        context: Context,
        treeUri: Uri,
        parentDocId: String = DocumentsContract.getTreeDocumentId(treeUri),
        depth: Int,
        out: MutableList<IndexedFile>,
    ) {
        if (depth > 1 || out.size >= 120) return
        val childrenUri = DocumentsContract.buildChildDocumentsUriUsingTree(treeUri, parentDocId)
        val projection = arrayOf(
            DocumentsContract.Document.COLUMN_DOCUMENT_ID,
            DocumentsContract.Document.COLUMN_DISPLAY_NAME,
            DocumentsContract.Document.COLUMN_MIME_TYPE,
            DocumentsContract.Document.COLUMN_SIZE,
            DocumentsContract.Document.COLUMN_LAST_MODIFIED,
        )
        runCatching {
            context.contentResolver.query(childrenUri, projection, null, null, null)?.use { c ->
                val idIdx = c.getColumnIndex(DocumentsContract.Document.COLUMN_DOCUMENT_ID)
                val nameIdx = c.getColumnIndex(DocumentsContract.Document.COLUMN_DISPLAY_NAME)
                val mimeIdx = c.getColumnIndex(DocumentsContract.Document.COLUMN_MIME_TYPE)
                val sizeIdx = c.getColumnIndex(DocumentsContract.Document.COLUMN_SIZE)
                val modIdx = c.getColumnIndex(DocumentsContract.Document.COLUMN_LAST_MODIFIED)
                while (c.moveToNext() && out.size < 120) {
                    val docId = if (idIdx >= 0) c.getString(idIdx) ?: continue else continue
                    val name = if (nameIdx >= 0) c.getString(nameIdx)?.trim().orEmpty() else ""
                    val mime = if (mimeIdx >= 0) c.getString(mimeIdx)?.trim().orEmpty() else ""
                    if (name.isEmpty()) continue
                    if (mime == DocumentsContract.Document.MIME_TYPE_DIR) {
                        if (depth == 0) scanTree(context, treeUri, docId, depth + 1, out)
                        continue
                    }
                    val docUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, docId)
                    val size = if (sizeIdx >= 0) c.getLong(sizeIdx) else 0L
                    val mod = if (modIdx >= 0) c.getLong(modIdx) else 0L
                    out += IndexedFile(
                        fileId = "f_${idCounter.incrementAndGet()}",
                        uri = docUri,
                        displayName = name,
                        mimeType = mime.ifEmpty { "application/octet-stream" },
                        sizeBytes = size,
                        modifiedAtMs = mod,
                        source = "folder",
                    )
                }
            }
        }
    }

    private fun scanRecentPhotos(context: Context, limit: Int, out: MutableList<IndexedFile>) {
        val projection = arrayOf(
            MediaStore.Images.Media._ID,
            MediaStore.Images.Media.DISPLAY_NAME,
            MediaStore.Images.Media.MIME_TYPE,
            MediaStore.Images.Media.SIZE,
            MediaStore.Images.Media.DATE_MODIFIED,
        )
        runCatching {
            context.contentResolver.query(
                MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
                projection,
                null,
                null,
                "${MediaStore.Images.Media.DATE_MODIFIED} DESC",
            )?.use { c ->
                val idIdx = c.getColumnIndex(MediaStore.Images.Media._ID)
                val nameIdx = c.getColumnIndex(MediaStore.Images.Media.DISPLAY_NAME)
                val mimeIdx = c.getColumnIndex(MediaStore.Images.Media.MIME_TYPE)
                val sizeIdx = c.getColumnIndex(MediaStore.Images.Media.SIZE)
                val modIdx = c.getColumnIndex(MediaStore.Images.Media.DATE_MODIFIED)
                var count = 0
                while (c.moveToNext() && count < limit) {
                    val id = if (idIdx >= 0) c.getLong(idIdx) else continue
                    val name = if (nameIdx >= 0) c.getString(nameIdx)?.trim().orEmpty() else "photo_$id"
                    val mime = if (mimeIdx >= 0) c.getString(mimeIdx)?.trim().orEmpty() else "image/jpeg"
                    val size = if (sizeIdx >= 0) c.getLong(sizeIdx) else 0L
                    val modSec = if (modIdx >= 0) c.getLong(modIdx) else 0L
                    val uri = Uri.withAppendedPath(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, id.toString())
                    out += IndexedFile(
                        fileId = "f_${idCounter.incrementAndGet()}",
                        uri = uri,
                        displayName = name,
                        mimeType = mime.ifEmpty { "image/jpeg" },
                        sizeBytes = size,
                        modifiedAtMs = modSec * 1000L,
                        source = "photo",
                    )
                    count++
                }
            }
        }
    }

    private fun encodeImageUriToPngBase64(context: Context, uri: Uri): String? {
        val raw = context.contentResolver.openInputStream(uri)?.use { BitmapFactory.decodeStream(it) }
            ?: return null
        val scaled = try {
            val maxEdge = maxOf(raw.width, raw.height)
            if (maxEdge > MAX_PHOTO_EDGE_PX) {
                val ratio = MAX_PHOTO_EDGE_PX.toFloat() / maxEdge.toFloat()
                Bitmap.createScaledBitmap(
                    raw,
                    (raw.width * ratio).toInt().coerceAtLeast(1),
                    (raw.height * ratio).toInt().coerceAtLeast(1),
                    true,
                )
            } else {
                raw
            }
        } finally {
            // recycled below if a new scaled bitmap was created
        }
        return try {
            val bos = ByteArrayOutputStream()
            scaled.compress(Bitmap.CompressFormat.PNG, 90, bos)
            Base64.encodeToString(bos.toByteArray(), Base64.NO_WRAP)
        } finally {
            if (scaled !== raw) scaled.recycle()
            raw.recycle()
        }
    }

    private fun errorJson(msg: String): String = buildJsonObject {
        put("ok", false)
        put("error", msg)
    }.toString()
}
