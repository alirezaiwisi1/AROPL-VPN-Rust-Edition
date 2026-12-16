package com.aropl.vpn

import android.app.NativeActivity
import android.content.Intent
import android.net.VpnService
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import com.aropl.vpn.core.Bridge
import java.io.File

/**
 * The activity is native: the Rust library (see the manifest's
 * `android.app.lib_name`) draws the whole interface through Slint, and this
 * class only does the two things the platform insists a Java Activity does —
 * ask for the VPN permission and start the service that owns the interface.
 *
 * Who decides when the VPN is on is the Rust interface: it writes
 * `tunnel.want` in the data directory (see aropl-core's `control`), and this
 * class watches that file and brings the permission prompt and the service
 * up when the switch is pressed. The service writes `tunnel.state` back and
 * the interface reads it, so neither side needs the other's memory.
 */
class MainActivity : NativeActivity() {

    private val handler = Handler(Looper.getMainLooper())
    private var permissionAsked = false
    private var serviceRunning = false

    /**
     * Checks the want file often enough that the switch feels immediate.
     * Reading a small file twice a second costs nothing measurable, and it is
     * the only channel between the Rust interface and this class.
     */
    private val poll = object : Runnable {
        override fun run() {
            watch()
            handler.postDelayed(this, POLL_MS)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        handler.postDelayed(poll, POLL_MS)
    }

    override fun onDestroy() {
        handler.removeCallbacks(poll)
        super.onDestroy()
    }

    /** Read the want file and act on it: start, or stop. */
    private fun watch() {
        val want = File(filesDir, WANT_FILE)
        val text = try {
            if (want.exists()) want.readText().trim() else ""
        } catch (_: Exception) {
            ""
        }
        when (text) {
            "on" -> if (!serviceRunning) requestPermissionThenStart()
            "off" -> if (serviceRunning) stopVpn()
        }
    }

    /** Ask the system for VPN permission if needed; then start the service. */
    private fun requestPermissionThenStart() {
        val intent = VpnService.prepare(this)
        if (intent == null) {
            startVpn()
            return
        }
        // One prompt at a time: the poll would otherwise stack them.
        if (permissionAsked) return
        permissionAsked = true
        startActivityForResult(intent, REQUEST_VPN)
    }

    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (requestCode == REQUEST_VPN) {
            permissionAsked = false
            if (resultCode == RESULT_OK) {
                startVpn()
            } else {
                // Refused: say so, or the window would wait on `starting`.
                writeState("error: the VPN permission was not given")
                clearWant()
            }
        }
        super.onActivityResult(requestCode, resultCode, data)
    }

    private fun startVpn() {
        val config = Bridge.nativeInit(filesDir.absolutePath, 0, Bridge.nativeDirectApps())
        val intent = Intent(this, AroplVpnService::class.java).apply {
            action = AroplVpnService.ACTION_START
            putExtra(AroplVpnService.EXTRA_CONFIG, config)
        }
        startService(intent)
        serviceRunning = true
        writeState("starting")
    }

    private fun stopVpn() {
        val intent = Intent(this, AroplVpnService::class.java).apply {
            action = AroplVpnService.ACTION_STOP
        }
        startService(intent)
        serviceRunning = false
        writeState("off")
    }

    /** Clears the request after it was served, so a fresh launch is off. */
    private fun clearWant() {
        try {
            File(filesDir, WANT_FILE).writeText("off\n")
        } catch (_: Exception) {
        }
    }

    private fun writeState(state: String) {
        try {
            File(filesDir, STATE_FILE).writeText("$state\n")
        } catch (_: Exception) {
        }
    }

    companion object {
        private const val REQUEST_VPN = 1001
        private const val POLL_MS = 250L
        const val WANT_FILE = "tunnel.want"
        const val STATE_FILE = "tunnel.state"
    }
}
