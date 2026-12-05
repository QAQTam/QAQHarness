package com.qaqh.harness.connection

import android.content.Context
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.util.Log
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * 监听 Android 系统网络切换（Wi-Fi ↔ 5G / LinkProperties 变化），防抖后通知
 * 进程内 Rust MobileHost 触发双后端互联（iroh QUIC）路径重探。
 */
internal class NetworkMonitor(
    context: Context,
    private val scope: CoroutineScope,
    private val onNetworkChanged: () -> Unit,
) {
    private val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
    private var debounceJob: Job? = null
    private var registered = false

    private val callback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) = scheduleNotify("onAvailable")
        override fun onLost(network: Network) = scheduleNotify("onLost")
        override fun onLinkPropertiesChanged(network: Network, linkProperties: LinkProperties) =
            scheduleNotify("onLinkPropertiesChanged")
    }

    fun start() {
        val manager = cm ?: return
        if (registered) return
        runCatching {
            manager.registerDefaultNetworkCallback(callback)
            registered = true
        }.onFailure {
            Log.w(TAG, "registerDefaultNetworkCallback failed: ${it.message}")
        }
    }

    fun stop() {
        debounceJob?.cancel()
        debounceJob = null
        val manager = cm ?: return
        if (!registered) return
        runCatching { manager.unregisterNetworkCallback(callback) }
        registered = false
    }

    private fun scheduleNotify(reason: String) {
        debounceJob?.cancel()
        debounceJob = scope.launch {
            delay(DEBOUNCE_MS)
            Log.d(TAG, "network transition ($reason) -> notify mesh")
            runCatching { onNetworkChanged() }
        }
    }

    private companion object {
        const val TAG = "NetworkMonitor"
        const val DEBOUNCE_MS = 400L
    }
}
