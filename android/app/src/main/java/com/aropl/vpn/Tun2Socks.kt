package com.aropl.vpn

import android.os.ParcelFileDescriptor

/**
 * hev-socks5-tunnel: the C library that takes the VPN's packets apart and
 * opens one SOCKS5 connection to the Rust core for each TCP connection, on a
 * thread of its own. A packet stack in Rust would cost two to three times its
 * CPU, which is why the original uses it too.
 *
 * The library binds these native methods to this class by name when it loads;
 * `proguard-rules.pro` keeps them and `build.gradle.kts` names the class.
 */
object Tun2Socks {
    private external fun TProxyStartService(configPath: String, fd: Int): Boolean
    private external fun TProxyStopService(): Boolean
    private external fun TProxyIsRunning(): Boolean

    @Suppress("unused") // The library binds all four, or none.
    private external fun TProxyGetStats(): LongArray

    /** The VPN's device: the library only borrows it. */
    private var device: ParcelFileDescriptor? = null

    /**
     * Runs the library on [tun], which this now owns, instead of a device it
     * ran on before. False, or a throw, when it could not start: [tun] is
     * closed then, which ends the VPN instead of holding the phone's traffic.
     */
    @Synchronized
    fun start(configPath: String, tun: ParcelFileDescriptor): Boolean {
        try {
            stop()
            System.loadLibrary("hev-socks5-tunnel")
            device = tun
            if (TProxyStartService(configPath, tun.fd)) return true
        } catch (e: Throwable) {
            device = null
            tun.close()
            throw e
        }
        stop()
        return false
    }

    /** Stops the library, which ends its connections, and closes the device. */
    @Synchronized
    fun stop() {
        val tun = device ?: return
        device = null
        TProxyStopService()
        tun.close()
    }

    /** It runs on a device: started and not stopped. */
    @Synchronized
    fun started(): Boolean = device != null

    @Synchronized
    fun ended(): Boolean = device != null && !TProxyIsRunning()
}
