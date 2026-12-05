package com.qaqh.harness.data.device

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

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
}
