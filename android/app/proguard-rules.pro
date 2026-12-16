# The JNI entry points are called by name from Rust.
-keepclasseswithmembernames class com.aropl.vpn.core.Bridge { native <methods>; }
-keep class com.aropl.vpn.MainActivity
-keep class com.aropl.vpn.AroplVpnService
# hev-socks5-tunnel binds these by name when the library loads, and its JNI
# bridge looks the class and fields up by reflection.
-keep class com.aropl.vpn.Tun2Socks { *; }
