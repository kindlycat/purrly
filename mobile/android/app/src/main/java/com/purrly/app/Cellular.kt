package com.purrly.app

import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.os.Handler
import android.os.Looper
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/**
 * Knows whether the phone is online through its cellular network, where the stream
 * may have another quality.
 */
object Cellular {
    var isUsed by mutableStateOf(false)
        private set

    init {
        val connections = appContext.getSystemService(ConnectivityManager::class.java)
        note(connections.getNetworkCapabilities(connections.activeNetwork))
        // Without a connection, what it was before stays.
        connections.registerDefaultNetworkCallback(object : ConnectivityManager.NetworkCallback() {
            override fun onCapabilitiesChanged(network: Network, capabilities: NetworkCapabilities) = note(capabilities)
        }, Handler(Looper.getMainLooper()))
    }

    private fun note(capabilities: NetworkCapabilities?) {
        isUsed = (capabilities ?: return).hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) &&
            !capabilities.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)
    }
}
