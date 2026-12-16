package mobile;

/**
 * The core's interface, as gomobile generated it for the original Go core
 * (core/mobile/mobile.go): the same class, methods and exceptions, so the
 * app's Kotlin is unchanged. The methods are implemented in Rust
 * (crates/aropl-mobile, libaropl_mobile.so).
 */
public abstract class Mobile {
    static {
        System.loadLibrary("aropl_mobile");
    }

    private Mobile() {}

    public static native void start(String dataDir, boolean on) throws Exception;
    public static native void stop();
    public static native boolean running();
    public static native void setOn(boolean on);
    public static native void connect();
    public static native boolean isOn();
    public static native boolean connectPending();
    public static native boolean confirmed();
    public static native String exitCountry();
    public static native void networkChanged(boolean connected);
    public static native String lastError();
    public static native String dashboardAddress();
    public static native String directApps();
    public static native String proxyAddress();
    public static native void setProxyListener(boolean open);
    public static native String speed();
    public static native int tunMTU();
    public static native String tunConfig(int mtu) throws Exception;
    public static native void stopTun();
    public static native void note(String message);
    public static native void setTimeZone(String name, int offsetSeconds);
    public static native void setWarpEngine(String path);
    public static native boolean diagnostic();
}
