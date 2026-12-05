package com.qaqh.harness.data.device

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayOutputStream
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream

class DeviceProfileAndActionTest {

    @Test
    fun `smallestWidthDp classifies mobile vs tablet at 600dp threshold`() {
        assertEquals(DeviceClass.MOBILE, DeviceProfile.classifySmallestWidthDp(360))
        assertEquals(DeviceClass.MOBILE, DeviceProfile.classifySmallestWidthDp(599))
        assertEquals(DeviceClass.TABLET, DeviceProfile.classifySmallestWidthDp(600))
        assertEquals(DeviceClass.TABLET, DeviceProfile.classifySmallestWidthDp(840))
    }

    @Test
    fun `matchApp resolves exact package, exact label, chinese alias, and fuzzy substring`() {
        val apps = listOf(
            InstalledApp("com.tencent.mm", "微信"),
            InstalledApp("com.autonavi.minimap", "高德地图"),
            InstalledApp("cn.hsa.app", "国家医保服务平台"),
            InstalledApp("com.eg.android.AlipayGphone", "支付宝"),
        )
        assertEquals("com.tencent.mm", AndroidActionExecutor.matchApp(apps, "com.tencent.mm")?.packageName)
        assertEquals("com.tencent.mm", AndroidActionExecutor.matchApp(apps, "微信")?.packageName)
        assertEquals("com.tencent.mm", AndroidActionExecutor.matchApp(apps, "WeChat")?.packageName)
        assertEquals("com.autonavi.minimap", AndroidActionExecutor.matchApp(apps, "高德")?.packageName)
        assertEquals("cn.hsa.app", AndroidActionExecutor.matchApp(apps, "医保")?.packageName)
        assertNull(AndroidActionExecutor.matchApp(apps, "不存在的应用"))
    }

    @Test
    fun `extractDocxText parses Chinese paragraphs from word document xml`() {
        val xml = """
            <?xml version="1.0" encoding="UTF-8"?>
            <w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
              <w:body>
                <w:p><w:r><w:t>体检报告摘要</w:t></w:r></w:p>
                <w:p><w:r><w:t>血压正常，建议每日散步30分钟。</w:t></w:r></w:p>
              </w:body>
            </w:document>
        """.trimIndent()
        val bos = ByteArrayOutputStream()
        ZipOutputStream(bos).use { zos ->
            zos.putNextEntry(ZipEntry("word/document.xml"))
            zos.write(xml.toByteArray(Charsets.UTF_8))
            zos.closeEntry()
        }
        val extracted = DocumentHelper.extractDocxText(bos.toByteArray())
        assertEquals("体检报告摘要\n血压正常，建议每日散步30分钟。", extracted)
        assertTrue(DocumentHelper.isPdf("report.PDF", null))
        assertTrue(DocumentHelper.isDocx("通知.docx", null))
    }

    @Test
    fun `searchContacts prioritizes starred and matches chinese names or digits`() {
        val list = listOf(
            ContactEntry("张医生", "138-0013-8000", starred = false),
            ContactEntry("儿子", "139 1234 5678", starred = true),
            ContactEntry("女儿", "137-9876-5432", starred = true),
        )
        val defaults = AndroidContactsHelper.searchContacts(list, "")
        assertEquals(listOf("儿子", "女儿"), defaults.map { it.displayName })

        val byName = AndroidContactsHelper.searchContacts(list, "医生")
        assertEquals("张医生", byName.single().displayName)

        val byDigits = AndroidContactsHelper.searchContacts(list, "5678")
        assertEquals("儿子", byDigits.single().displayName)
    }
}
