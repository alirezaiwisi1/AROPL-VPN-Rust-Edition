# The JNI entry points are called by name from Rust.
-keepclasseswithmembernames class com.aropl.vpn.core.Bridge { native <methods>; }
-keep class com.aropl.vpn.MainActivity
-keep class com.aropl.vpn.AroplVpnService
