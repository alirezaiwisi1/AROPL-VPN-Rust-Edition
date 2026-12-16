package com.aropl.vpn.core

/**
 * The JNI surface: every decision comes from Rust, this class only carries
 * the answers across. Strings returned are freed with [freeString].
 */
object Bridge {
    init {
        System.loadLibrary("aropl_android")
    }

    external fun nativeInit(dataDir: String, mtu: Int, excluded: String): String
    external fun nativeOpenTunnel(): String
    external fun nativeCloseTunnel()
    external fun nativeStart(): Int
    external fun nativeStop()
    external fun nativeIsOn(): Int
    external fun nativeLastError(): String
    external fun nativeTunMtu(): Int
    external fun nativeDirectApps(): String
    external fun nativeDataDir(): String
    external fun nativeVersion(): String
    external fun nativeNetworkChanged(connected: Int)
    external fun nativeIsFakeAddress(address: String): Int
    external fun nativeFreeString(text: String)
}
