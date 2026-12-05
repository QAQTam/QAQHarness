package com.qaqh.harness.data.pairing

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * 配对执行器(Rust core 版):
 * - [PairingPayload.Pairing] → Rust `pair_device`(POST /ringing/v2/pair,免鉴权)
 *   换 device_token;TLS pin 在 Rust 侧注入(tls_fp 透传);
 * - [PairingPayload.Direct] → 开发降级,凭据直接入库(连通性由连接层验证)。
 * 成功即返回要持久化的 [StoredCredentials]。
 */
class PairingClient(private val deviceName: String) {

    suspend fun pair(payload: PairingPayload): StoredCredentials = when (payload) {
        is PairingPayload.Direct -> withContext(Dispatchers.IO) { direct(payload) }
        is PairingPayload.Pairing -> withContext(Dispatchers.IO) { exchangePairingToken(payload) }
    }

    private fun direct(payload: PairingPayload.Direct): StoredCredentials = StoredCredentials(
        baseUrl = payload.baseUrl,
        token = payload.token,
        deviceId = "direct",
        deviceName = deviceName,
        pairedAtMs = System.currentTimeMillis(),
        tlsFingerprint = payload.tlsFingerprint,
    )

    private suspend fun exchangePairingToken(payload: PairingPayload.Pairing): StoredCredentials {
        throw PairingPayloadException("V2 局域网配对已退役，当前已切换至本地无头内核，等待 V3/iroh 双后端互联配对")
    }
}
