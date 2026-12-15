package com.aropl.vpn

import android.content.Intent
import android.net.VpnService
import android.os.ParcelFileDescriptor
import com.aropl.vpn.core.Bridge
import org.json.JSONObject

/**
 * The platform requires a Service to own the VPN interface, so this is one:
 * it applies the interface configuration the Rust core produces and hands
 * the file descriptor back. It holds no policy of its own.
 */
class AroplVpnService : VpnService() {

    private var tun: ParcelFileDescriptor? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_START -> startTunnel(intent.getStringExtra(EXTRA_CONFIG))
            ACTION_STOP -> stopTunnel()
        }
        return START_STICKY
    }

    /** Apply [configJson] (from Bridge.nativeInit) and establish the interface. */
    private fun startTunnel(configJson: String?) {
        if (configJson == null) return
        val config = JSONObject(configJson)
        if (config.has("error")) {
            stopSelf()
            return
        }
        val builder = Builder()
            .setSession("AROPL VPN")
            .setMtu(config.getInt("mtu"))
            .addAddress(config.getString("address"), config.getInt("prefixLen"))
            .addDnsServer(config.getString("dns"))
            .setBlocking(true)

        if (config.getBoolean("routeV4")) builder.addRoute("0.0.0.0", 0)
        if (config.getBoolean("routeV6")) builder.addRoute("::", 0)

        val excluded = config.optJSONArray("excluded")
        if (excluded != null) {
            for (i in 0 until excluded.length()) {
                try {
                    builder.addDisallowedApplication(excluded.getString(i))
                } catch (_: Exception) {
                    // A package that is not installed anymore: skip it.
                }
            }
        }

        tun?.close()
        tun = builder.establish()
        Bridge.nativeStart()
    }

    private fun stopTunnel() {
        tun?.close()
        tun = null
        Bridge.nativeStop()
        stopSelf()
    }

    override fun onRevoke() {
        stopTunnel()
        super.onRevoke()
    }

    override fun onDestroy() {
        tun?.close()
        tun = null
        super.onDestroy()
    }

    companion object {
        const val ACTION_START = "com.aropl.vpn.START"
        const val ACTION_STOP = "com.aropl.vpn.STOP"
        const val EXTRA_CONFIG = "config"
    }
}
