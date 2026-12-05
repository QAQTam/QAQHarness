package com.qaqh.harness.data.device

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.provider.ContactsContract
import androidx.core.content.ContextCompat

data class ContactEntry(
    val displayName: String,
    val phoneNumber: String,
    val starred: Boolean = false,
)

/**
 * Android 标准 ContactsContract 通讯录读取器（OxygenOS / Google Contacts 原生兼容）：
 * - 仅需 READ_CONTACTS 运行时权限，不申请高危 CALL_PHONE；
 * - 拨号统一走 AndroidActionExecutor.openDialer（ACTION_DIAL 预填号码，由用户亲手点呼出）。
 */
object AndroidContactsHelper {

    fun hasReadPermission(context: Context): Boolean =
        ContextCompat.checkSelfPermission(context, Manifest.permission.READ_CONTACTS) ==
            PackageManager.PERMISSION_GRANTED

    /** 读取本机通讯录（星标联系人优先，自动去重相同姓名+号码）。 */
    fun loadContacts(context: Context, limit: Int = 300): List<ContactEntry> {
        if (!hasReadPermission(context)) return emptyList()
        val projection = arrayOf(
            ContactsContract.CommonDataKinds.Phone.DISPLAY_NAME,
            ContactsContract.CommonDataKinds.Phone.NUMBER,
            ContactsContract.CommonDataKinds.Phone.STARRED,
        )
        val sortOrder =
            "${ContactsContract.CommonDataKinds.Phone.STARRED} DESC, " +
                "${ContactsContract.CommonDataKinds.Phone.DISPLAY_NAME} ASC"

        val result = ArrayList<ContactEntry>()
        val seen = HashSet<String>()
        runCatching {
            context.contentResolver.query(
                ContactsContract.CommonDataKinds.Phone.CONTENT_URI,
                projection,
                null,
                null,
                sortOrder,
            )?.use { cursor ->
                val nameIdx = cursor.getColumnIndex(ContactsContract.CommonDataKinds.Phone.DISPLAY_NAME)
                val numIdx = cursor.getColumnIndex(ContactsContract.CommonDataKinds.Phone.NUMBER)
                val starIdx = cursor.getColumnIndex(ContactsContract.CommonDataKinds.Phone.STARRED)
                while (cursor.moveToNext() && result.size < limit) {
                    val name = if (nameIdx >= 0) cursor.getString(nameIdx)?.trim().orEmpty() else ""
                    val rawNum = if (numIdx >= 0) cursor.getString(numIdx)?.trim().orEmpty() else ""
                    if (name.isEmpty() || rawNum.isEmpty()) continue
                    val normalized = normalizePhone(rawNum)
                    val dedupKey = "${name.lowercase()}|$normalized"
                    if (!seen.add(dedupKey)) continue
                    val starred = starIdx >= 0 && cursor.getInt(starIdx) == 1
                    result += ContactEntry(
                        displayName = name,
                        phoneNumber = rawNum,
                        starred = starred,
                    )
                }
            }
        }
        return result
    }

    /** 纯函数联系人搜索：精确姓名 > 前缀匹配 > 包含匹配 > 号码片段匹配（星标优先）。 */
    internal fun searchContacts(
        contacts: List<ContactEntry>,
        rawQuery: String,
        maxResults: Int = 8,
    ): List<ContactEntry> {
        val q = rawQuery.trim()
        if (q.isEmpty()) {
            val starred = contacts.filter { it.starred }
            return (if (starred.isNotEmpty()) starred else contacts).take(maxResults)
        }
        val qLower = q.lowercase()
        val qDigits = normalizePhone(q)
        return contacts
            .mapNotNull { c ->
                val nameLower = c.displayName.lowercase()
                val numDigits = normalizePhone(c.phoneNumber)
                val score = when {
                    nameLower == qLower -> 100
                    nameLower.startsWith(qLower) -> 80
                    nameLower.contains(qLower) -> 60
                    qDigits.length >= 3 && numDigits.contains(qDigits) -> 40
                    else -> return@mapNotNull null
                } + if (c.starred) 10 else 0
                c to score
            }
            .sortedByDescending { it.second }
            .take(maxResults)
            .map { it.first }
    }

    internal fun normalizePhone(raw: String): String =
        raw.filter { it.isDigit() || it == '+' }
}
