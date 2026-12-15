package com.aropl.vpn

import android.app.NativeActivity
import android.content.Intent
import android.net.VpnService
import android.os.Bundle
import com.aropl.vpn.core.Bridge

/**
 * The activity is native: the Rust library (see the manifest's
 * `android.app.lib_name`) draws the whole interface through Slint, and this
 * class only does the two things the platform insists a Java Activity does —
 * ask for the VPN permission and start the service that owns the interface.
 */
class MainActivity : NativeActivity() {

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        prepareVpn()
    }

    /** Ask the system for VPN permission; the service starts when it is given. */
    private fun prepareVpn() {
        val intent = VpnService.prepare(this)
        if (intent == null) {
            startVpn()
            return
        }
        startActivityForResult(intent, REQUEST_VPN)
    }

    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (requestCode == REQUEST_VPN && resultCode == RESULT_OK) {
            startVpn()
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
    }

    companion object {
        private const val REQUEST_VPN = 1001
    }
}
