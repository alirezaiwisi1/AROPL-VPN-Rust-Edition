# hev-socks5-tunnel binds its native methods to this class by name.
-keep class com.arman.firefoxvpn.Tun2Socks { *; }

# The Rust core's JNI functions bind to these native methods by name.
-keep class mobile.Mobile { *; }
