package com.aropl.vpn

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
import android.net.VpnService
import android.os.ParcelFileDescriptor
import com.aropl.vpn.core.Bridge
import org.json.JSONObject
import java.io.File

/**
 * The platform requires a Service to own the VPN interface, so this is one:
 * it applies the interface configuration the Rust core produces, hands the
 * file descriptor to the tunnel library, and reports where it got to in
 * `tunnel.state` for the interface to read.
 *
 * Android 14 ends a service that neither went to the foreground nor stopped,
 * so the tunnel runs with a notification the user can tap to come back.
 */
class AroplVpnService : VpnService() {

    private var tun: ParcelFileDescriptor? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_START -> {
                goForeground()
                startTunnel(intent.getStringExtra(EXTRA_CONFIG))
            }
            ACTION_STOP -> stopTunnel()
        }
        // Not sticky: a restart arrives without the config and the core's
        // state died with the process, so it would hold an empty service.
        return START_NOT_STICKY
    }

    /** Apply [configJson] (from Bridge.nativeInit) and establish the interface. */
    private fun startTunnel(configJson: String?) {
        if (configJson == null) return
        val config = JSONObject(configJson)
        if (config.has("error")) {
            report("error: " + config.optString("error", "the settings did not load"))
            stopSelf()
            return
        }
        val builder = Builder()
            .setSession("AROPL VPN")
            .setMtu(config.getInt("mtu"))
            .addAddress(config.getString("address"), config.getInt("prefixLen"))
            .addDnsServer(config.getString("dns"))
            .setBlocking(true)

        // The core's own connections to the proxy must not enter the VPN,
        // or every tunnel would loop back into itself.
        builder.addDisallowedApplication(packageName)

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
        val established = builder.establish()
        if (established == null) {
            // The platform refused the interface (another VPN holds it, or
            // the permission was withdrawn).
            report("error: the platform refused the VPN interface")
            Bridge.nativeCloseTunnel()
            stopSelf()
            return
        }
        // The order matters: the core's listener and the tunnel library's
        // configuration exist before the library starts, or its first
        // connection has nowhere to go.
        val configPath = Bridge.nativeOpenTunnel()
        if (configPath.startsWith("error")) {
            report(configPath)
            established.close()
            stopSelf()
            return
        }
        // Tun2Socks closes the interface itself when it does not start.
        val failure = try {
            if (Tun2Socks.start(configPath, established)) null else "unknown"
        } catch (e: Throwable) {
            e.message ?: "unknown"
        }
        if (failure != null) {
            Bridge.nativeCloseTunnel()
            report("error: the tunnel library did not start: $failure")
            stopSelf()
            return
        }
        tun = established
        report("on")
    }

    private fun stopTunnel() {
        Tun2Socks.stop()
        Bridge.nativeCloseTunnel()
        tun = null
        report("off")
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    override fun onRevoke() {
        stopTunnel()
        super.onRevoke()
    }

    override fun onDestroy() {
        Tun2Socks.stop()
        Bridge.nativeCloseTunnel()
        tun = null
        super.onDestroy()
    }

    /** What the interface reads to know where the tunnel got to. */
    private fun report(state: String) {
        try {
            File(filesDir, MainActivity.STATE_FILE).writeText("$state\n")
        } catch (_: Exception) {
        }
    }

    /**
     * A VPN that outlives the window is a foreground service on Android 14,
     * and a foreground service without a notification is a crash.
     */
    private fun goForeground() {
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(
            NotificationChannel(CHANNEL, "AROPL VPN", NotificationManager.IMPORTANCE_LOW).apply {
                description = "The tunnel is on"
                setShowBadge(false)
            }
        )
        val open = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE,
        )
        val notification: Notification = Notification.Builder(this, CHANNEL)
            .setContentTitle("AROPL VPN")
            .setContentText("The tunnel is on")
            .setSmallIcon(R.drawable.ic_launcher_foreground)
            .setContentIntent(open)
            .setOngoing(true)
            .build()
        startForeground(NOTIFICATION_ID, notification)
    }

    companion object {
        const val ACTION_START = "com.aropl.vpn.START"
        const val ACTION_STOP = "com.aropl.vpn.STOP"
        const val EXTRA_CONFIG = "config"
        private const val CHANNEL = "aropl-vpn"
        private const val NOTIFICATION_ID = 1
    }
}
