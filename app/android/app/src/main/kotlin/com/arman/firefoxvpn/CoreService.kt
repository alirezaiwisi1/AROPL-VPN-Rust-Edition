package com.arman.firefoxvpn

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.VpnService
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.util.Log
import android.widget.Toast
import java.io.File
import java.util.Locale
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Whether a network counts as up for the core: it offers the internet and is
 * no sign-in page. Android's VALIDATED is not needed: its check (Google's) is
 * blocked on some filtered networks where the VPN's servers still work.
 */
internal fun hasPublicInternet(internet: Boolean, captivePortal: Boolean): Boolean =
    internet && !captivePortal

/**
 * The Go core (core/mobile, built into libs/core.aar by gomobile) runs in
 * this process. While the UI is open it runs with the proxy off, so the
 * settings and the accounts work. Turned on (the app's button, the Quick
 * Settings tile), this service keeps the core running in the foreground.
 * In VPN mode it is also the phone's VPN: it runs hev-socks5-tunnel on the
 * VPN's TUN device (Tun2Socks), which sends every app's traffic to the core; the
 * app itself is left out of the VPN, so the core's own connections go straight
 * out. In proxy mode there is no VPN: only apps set up to use the local
 * proxy (127.0.0.1 and the proxy port) go through it. The notification's
 * Stop action turns it off.
 */
class CoreService : VpnService() {
    private val main = Handler(Looper.getMainLooper())

    /** The country the notification shows; "" for "Connecting…", NO_NETWORK for none. */
    private var shownCountry: String? = null

    /** The local proxy the notification names (proxy mode); "" for none. */
    private var shownProxy = ""

    /** The speed the notification shows (the user's choice); "" for none. */
    private var shownSpeed = ""

    /** Android reported that no network is connected (no Wi-Fi, no mobile data). */
    @Volatile
    private var offline = false

    /** onDestroy ran: a network callback still in flight must not post again. */
    @Volatile
    private var destroyed = false

    /**
     * Keeps the notification on the country the traffic leaves from, and
     * the routing region's apps among the bypassed ones (checkSuggested).
     */
    private val watchCountry = object : Runnable {
        override fun run() {
            if (destroyed) return
            // Turned off: the notification goes with the service. Posting it
            // now, between Android removing it and onDestroy, would leave it
            // behind with no service.
            if (!on) return
            if (!mobile.Mobile.running()) {
                Log.e(TAG, "the core stopped; turning the VPN off")
                turnOff(this@CoreService, "core_stopped")
                return
            }
            // The core finished its attempts: the VPN and its notification go too.
            if (!mobile.Mobile.isOn()) {
                Log.w(TAG, "the connect was given up; turning the VPN off")
                turnOff(this@CoreService, "connect_given_up")
                return
            }
            // It could not start: without it the VPN would hold the phone's
            // traffic and carry none of it.
            if (Tun2Socks.ended() || (wantsTunnel && !Tun2Socks.started())) {
                Log.e(TAG, "the VPN's tunnel ended; turning the VPN off")
                turnOff(this@CoreService, "tunnel_ended")
                return
            }
            val code = when {
                // No network is said also while connecting: it is no wait.
                offline -> NO_NETWORK
                mobile.Mobile.connectPending() -> ""
                // The app's rule: "Connecting" until a test confirms the connection.
                mobile.Mobile.confirmed() -> mobile.Mobile.exitCountry()
                else -> ""
            }
            connected = on && code.length == 2
            ConnectWidget.updateAll(this@CoreService)
            // Proxy mode names the address apps connect to; the VPN needs none.
            val proxy = if (usesVpn(this@CoreService) || !mobile.Mobile.running()) "" else mobile.Mobile.proxyAddress()
            // With the screen off nobody sees the speed: no update every 2s.
            val screenOn = getSystemService(PowerManager::class.java)?.isInteractive != false
            val speed = if (screenOn && showSpeed(this@CoreService) && !offline && mobile.Mobile.running()) speedText(mobile.Mobile.speed()) else ""
            if (code != shownCountry || proxy != shownProxy || speed != shownSpeed) {
                shownCountry = code
                shownProxy = proxy
                shownSpeed = speed
                getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, notification(code))
            }
            if (on && usesVpn(this@CoreService) && routingEnabled(this@CoreService) && appMode(this@CoreService) == MODE_EXCLUDE) {
                checkSuggested()
            }
            // The speed changes all the time: shown, it is read more often.
            main.postDelayed(this, if (screenOn && showSpeed(this@CoreService)) SPEED_POLL_MS else COUNTRY_POLL_MS)
        }
    }

    private var networkCallback: ConnectivityManager.NetworkCallback? = null

    /** The network the VPN runs over, as watchNetwork last saw it. */
    @Volatile
    private var underlying: Network? = null

    /** This session started the VPN's tunnel (watchCountry checks it stays up). */
    @Volatile
    private var wantsTunnel = false

    /** Private DNS's server when it is set by name (strict), for the notification; null when not. */
    @Volatile
    private var privateDns: String? = null

    /**
     * Tells the core about the phone's network (apps may not read the route
     * table): lost, and back or another one, so the core reconnects to
     * Mozilla at once, and the app and the notification say at once when
     * there is none. The VPN follows it as its underlying network.
     *
     * The network watched is the best one that is not a VPN. This app's own
     * default network is no good for that on Android 12 and later: it can be
     * this VPN, whatever the app list says, and then a switch from Wi-Fi to
     * mobile data reached no one, the VPN stayed on the Wi-Fi that was gone,
     * and apps said "Waiting for network".
     */
    private fun watchNetwork() {
        if (networkCallback != null) return
        val callback = object : ConnectivityManager.NetworkCallback() {
            private var current: Network? = null
            private var lost = false

            override fun onAvailable(network: Network) {
                // Android delivers capabilities immediately afterward; reading them here races.
            }

            override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) {
                // This VPN's own network is no underlying one.
                if (caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) return
                val available = hasPublicInternet(
                    caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET),
                    caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_CAPTIVE_PORTAL),
                )
                // VALIDATED flipping back on the same network is no change: it
                // flickers where Google's check is blocked, and a change starts
                // WARP again, which cuts every UDP flow (a call's audio).
                // Or another network than the core last heard of: a switch
                // while the VPN was off (modem to SIM) reached no one, and the
                // core would take the new network for the old one.
                val changed = (current != null && current != network) ||
                    (current == null && lost) ||
                    (current == null && reportedNetwork != null && reportedNetwork != network) ||
                    (reportedDown != !available)
                // Only for another network: a signal or bandwidth update needs no binder call.
                if (current != network) setUnderlyingNetworks(arrayOf(network))
                current = network
                underlying = network
                lost = false
                if (changed) {
                    mobile.Mobile.networkChanged(available)
                    reportedDown = !available
                }
                reportedNetwork = network
                if (offline != !available) {
                    offline = !available
                    refreshNotification()
                }
            }

            override fun onLinkPropertiesChanged(network: Network, properties: LinkProperties) {
                // The user may set Private DNS to Automatic while connected.
                if (network != current || !wantsTunnel || Build.VERSION.SDK_INT < Build.VERSION_CODES.P) return
                val dns = properties.privateDnsServerName
                if (dns != privateDns) {
                    privateDns = dns
                    refreshNotification()
                }
            }

            override fun onLost(network: Network) {
                if (network != current) return // another one took over already
                current = null
                underlying = null
                lost = true
                setUnderlyingNetworks(null)
                mobile.Mobile.networkChanged(false)
                reportedDown = true
                offline = true
                refreshNotification()
            }
        }
        try {
            val connectivity = getSystemService(ConnectivityManager::class.java)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                val request = NetworkRequest.Builder()
                    .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                    .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
                    .build()
                connectivity.registerBestMatchingNetworkCallback(request, callback, main)
            } else {
                connectivity.registerDefaultNetworkCallback(callback)
            }
            networkCallback = callback
            // With no network at all the callback reports nothing: say so now.
            if (!hasNetwork(connectivity)) {
                mobile.Mobile.networkChanged(false)
                reportedDown = true
                offline = true
                refreshNotification()
            }
        } catch (e: Exception) {
            Log.w(TAG, "watching the network failed", e)
        }
    }

    /** Whether a network other than a VPN can reach the internet. */
    @Suppress("DEPRECATION") // allNetworks: the one way to list them all
    private fun hasNetwork(connectivity: ConnectivityManager): Boolean =
        connectivity.allNetworks.any { network ->
            val caps = connectivity.getNetworkCapabilities(network)
            caps != null &&
                hasPublicInternet(
                    caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET),
                    caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_CAPTIVE_PORTAL),
                ) &&
                !caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
        }

    /** Shows the network state in the notification now, not at the next poll. */
    private fun refreshNotification() {
        if (destroyed) return
        main.removeCallbacks(watchCountry)
        main.post(watchCountry)
    }

    private fun stopWatchingNetwork() {
        val callback = networkCallback ?: return
        networkCallback = null
        try {
            getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(callback)
        } catch (e: Exception) {
            // Not registered.
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            turnOff(this, "notification")
            return START_NOT_STICKY
        }
        if (intent?.action == ACTION_SHOW) {
            // Swiped away (Android 14+ allows it): back while the VPN is on
            // or still starting. Stopping a starting service would end it mid-connect.
            if (destroyed || (!on && !startupRequested)) {
                stopSelf(startId)
                return START_NOT_STICKY
            }
            if (!on) {
                // Starting: watchCountry does not post until it is on.
                getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, notification(""))
                return START_STICKY
            }
            shownCountry = null // differs from every code, NO_NETWORK too: notify() posts it again
            refreshNotification()
            return START_STICKY
        }
        if (intent?.action == ACTION_RECONNECT) {
            // New settings: the apps left out of the VPN, or the mode.
            // The local proxy for other apps is open in proxy mode only.
            mobile.Mobile.setProxyListener(!usesVpn(this))
            if (on) {
                if (usesVpn(this)) {
                    restartTunnel()
                } else {
                    wantsTunnel = false
                    privateDns = null
                    stopTunnel()
                }
            }
            return START_STICKY
        }
        try {
            startInForeground()
        } catch (e: Exception) {
            val error = e.message ?: e.javaClass.simpleName
            Log.e(TAG, "the VPN service could not enter foreground", e)
            startupRequested = false
            startupGeneration++
            finishStart(error)
            turnOff(this, "foreground_failed")
            return START_NOT_STICKY
        }
        promoted = true
        // Turned off before this ran: Android required the foreground first.
        if (stopWhenPromoted) {
            stopWhenPromoted = false
            turnOff(this, "off_before_foreground")
            return START_NOT_STICKY
        }
        // From the start: a network change during startup reaches the core,
        // and the first connect is not refused on last session's "no network".
        watchNetwork()
        if (!startupRequested) {
            startupRequested = true
            startupGeneration++
        }
        val generation = startupGeneration
        if (startupWorkerGeneration == generation) return START_STICKY
        startupWorkerGeneration = generation
        val restartedBySystem = intent == null
        startupWorker.execute {
            val error = try {
                // The local proxy for other apps is open in proxy mode only.
                mobile.Mobile.setProxyListener(!usesVpn(this))
                val startError = startCore(this, on = true)
                when {
                    startError != null -> startError
                    !mobile.Mobile.running() -> "the core did not start"
                    generation != startupGeneration -> {
                        if (!startupRequested) mobile.Mobile.setOn(false)
                        null
                    }
                    else -> {
                        if (restartedBySystem) {
                            if (!mobile.Mobile.isOn()) mobile.Mobile.setOn(true)
                        } else {
                            // Connect turns the proxy on before launching retries.
                            mobile.Mobile.connect()
                        }
                        when {
                            generation != startupGeneration -> null
                            !mobile.Mobile.isOn() -> "the core did not turn on"
                            usesVpn(this) && !startTunnel() -> "the VPN tunnel did not start"
                            else -> null
                        }
                    }
                }
            } catch (e: Exception) {
                e.message ?: e.javaClass.simpleName
            }
            main.post {
                if (startupWorkerGeneration == generation) startupWorkerGeneration = null
                if (generation != startupGeneration) {
                    // A newer start may own the tunnel now; only an abandoned one is stopped.
                    if (!startupRequested && !on) stopTunnel()
                    if (!startupRequested && mobile.Mobile.running()) mobile.Mobile.setOn(false)
                    return@post
                }
                startupRequested = false
                if (error != null) {
                    Log.e(TAG, "the VPN service did not start: $error")
                    finishStart(error)
                    turnOff(this, "start_failed")
                    return@post
                }
                on = true
                connected = false
                QuickTile.refresh(this)
                ConnectWidget.updateAll(this)
                main.removeCallbacks(watchCountry)
                main.post(watchCountry)
                finishStart(null)
            }
        }
        return START_STICKY
    }

    /** Another VPN took over, or the user ended this one in the settings. */
    override fun onRevoke() {
        CrashReport.note("Android revoked the VPN (another VPN, or the settings)")
        turnOff(this, "revoked")
    }

    override fun onTrimMemory(level: Int) {
        CrashReport.noteTrim("the VPN service", level)
        super.onTrimMemory(level)
    }

    @Deprecated("Deprecated in Java")
    override fun onLowMemory() {
        CrashReport.note("Android is low on memory (the VPN service)")
        @Suppress("DEPRECATION")
        super.onLowMemory()
    }

    override fun onTaskRemoved(rootIntent: Intent?) {
        CrashReport.note("the app was removed from the recent apps")
        super.onTaskRemoved(rootIntent)
    }

    override fun onDestroy() {
        CrashReport.note("the VPN service ends")
        // Ended by Android with the VPN still on: no turnOff said why.
        if (on) CrashReport.note("VPN turned off reason=destroy")
        destroyed = true
        promoted = false
        lockdown = false
        cancelPendingStart(STARTUP_CANCELLED)
        main.removeCallbacks(watchCountry)
        // A notification posted at the last moment goes too.
        getSystemService(NotificationManager::class.java).cancel(NOTIFICATION_ID)
        stopWatchingNetwork()
        stopTunnel()
        on = false
        connected = false
        QuickTile.refresh(this)
        ConnectWidget.updateAll(this)
        super.onDestroy()
    }

    /**
     * Builds the tunnel again on the running VPN, off the main thread as the
     * startup does: establish() and the native join of the last tunnel would
     * block the UI.
     */
    private fun restartTunnel() = startupWorker.execute {
        val ok = on && startTunnel()
        main.post {
            when {
                // Turned off meanwhile; a newer start owns the tunnel itself.
                !on && !startupRequested -> stopTunnel()
                on && !ok -> turnOff(this, "tunnel_failed")
            }
        }
    }

    /** Sets up the VPN interface and runs the tunnel to the core on its device. */
    private fun startTunnel(): Boolean {
        if (prepare(this) != null) {
            // No permission (revoked since): the app asks again.
            Log.w(TAG, "the VPN has no permission")
            return false
        }
        return try {
            // tun.mtu when the user set one, else the app's own.
            val mtu = mobile.Mobile.tunMTU().takeIf { it > 0 } ?: MTU
            val config = mobile.Mobile.tunConfig(mtu)
            val builder = Builder()
                .setSession(getString(R.string.app_name))
                .setMtu(mtu)
                .addAddress("172.19.0.1", 30)
                .addRoute("0.0.0.0", 0)
                // The tunnel answers DNS sent here (core/mobile), with
                // addresses that stand for names.
                .addDnsServer("172.19.0.2")
                .addAddress("fdfe:dcba:9876::1", 126)
                .addRoute("::", 0)
            applyApps(builder)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) builder.setMetered(false)
            val tun = builder.establish() ?: return false
            // Tun2Socks owns tun from here (it closes it when it cannot start):
            // nothing may throw before, or the interface leaks.
            if (!Tun2Socks.start(config, tun)) {
                Log.e(TAG, "the VPN's tunnel did not start")
                return false
            }
            // A new interface forgets the last one's underlying network.
            underlying?.let { setUnderlyingNetworks(arrayOf(it)) }
            tunnelUpAt = System.currentTimeMillis()
            wantsTunnel = true
            noteSystemVpnSettings()
            true
        } catch (e: Throwable) { // An Error too: the native library may not load.
            Log.e(TAG, "the VPN did not start", e)
            main.post { Toast.makeText(this, e.message ?: e.toString(), Toast.LENGTH_LONG).show() }
            false
        }
    }

    /**
     * Android settings that break the VPN's traffic, for the log and the user:
     * Private DNS set to a server's name sends DNS to it on port 853, which
     * the VPN does not carry, so nothing resolves; "Block connections without
     * VPN" (lockdown) cuts off the apps left out of the VPN.
     */
    private fun noteSystemVpnSettings() {
        val dns = try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                val connectivity = getSystemService(ConnectivityManager::class.java)
                val network = underlying ?: connectivity.activeNetwork
                network?.let { connectivity.getLinkProperties(it)?.privateDnsServerName }
            } else {
                null
            }
        } catch (_: Exception) {
            null
        }
        if (dns != null) {
            Log.w(TAG, "Private DNS is set to $dns: DNS cannot go through the VPN")
            CrashReport.note("private DNS strict (hostname): DNS will fail through the VPN")
        }
        if (dns != privateDns) {
            privateDns = dns
            refreshNotification()
        }
        lockdown = Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && isLockdownEnabled
        if (lockdown) {
            Log.w(TAG, "lockdown is on: apps left out of the VPN have no network")
            CrashReport.note("always-on lockdown: apps left out of the VPN are blocked")
        }
    }

    /**
     * Which apps use the VPN (Routing in the settings): only the chosen
     * ones (Proxy selected apps), or all but this app and the chosen ones
     * (Bypass selected apps). Apps no longer installed are skipped.
     */
    private fun applyApps(builder: Builder) {
        if (!routingEnabled(this)) {
            builder.addDisallowedApplication(packageName)
            return
        }
        fun each(packages: Set<String>, add: (String) -> Unit) {
            for (pkg in packages) {
                try {
                    add(pkg)
                } catch (e: PackageManager.NameNotFoundException) {
                    // Uninstalled since.
                }
            }
        }
        // Only the chosen apps that are still installed: with none, the
        // allow list would be empty, and Android would send every app, this
        // one included, into the VPN (a loop). Then it is as if none were
        // chosen. The Builder keeps what was added, so the count decides.
        if (appMode(this) == MODE_INCLUDE) {
            var added = 0
            each(appSet(this, ONLY) - packageName) {
                builder.addAllowedApplication(it)
                added++
            }
            if (added > 0) return
        }
        builder.addDisallowedApplication(packageName)
        each(appSet(this, BYPASS) - packageName) { builder.addDisallowedApplication(it) }
    }

    /** When the VPN interface last came up. */
    @Volatile
    private var tunnelUpAt = 0L

    /** A look at the region's apps runs in the background (checkSuggested). */
    private val suggesting = AtomicBoolean(false)

    /**
     * Keeps the region's apps up to date (suggest), off the UI's thread and
     * never while the VPN connects. The first time, before the user chose
     * any app, as soon as the region's list is there, and the VPN takes
     * them at once; after that every 3 days, once the VPN has run a while,
     * and the next connect takes the change: the running VPN is not cut.
     */
    private fun checkSuggested() {
        val first = !hasAppChoice(this)
        if (!first && (!suggestDue(this) || System.currentTimeMillis() - tunnelUpAt < SUGGEST_SETTLE_MS)) return
        if (!suggesting.compareAndSet(false, true)) return
        worker.execute {
            try {
                if (suggest(this) && first) {
                    restartTunnel()
                }
            } finally {
                suggesting.set(false)
            }
        }
    }

    private fun startInForeground() {
        val manager = getSystemService(NotificationManager::class.java)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            // No badge on the app icon: the notification is a state, not a
            // message (Samsung showed a "1"). A channel's badge setting is
            // fixed once created, so the old channel gives way to a new one.
            manager.deleteNotificationChannel(OLD_CHANNEL)
            manager.createNotificationChannel(
                NotificationChannel(CHANNEL, getString(R.string.notification_channel), NotificationManager.IMPORTANCE_LOW)
                    .apply { setShowBadge(false) },
            )
        }
        shownCountry = ""
        shownProxy = ""
        shownSpeed = ""
        val notification = notification("")
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        } else {
            startForeground(NOTIFICATION_ID, notification)
        }
    }

    /**
     * The Qaim flag, "البیعة لله" (Flutter's assets/flags/qaim.png, as in the
     * app): the notification's large icon for every connection; null if
     * unreadable.
     */
    private val qaimFlag: Bitmap? by lazy {
        runCatching { assets.open("flutter_assets/assets/flags/qaim.png").use(BitmapFactory::decodeStream) }.getOrNull()
    }

    /**
     * The VPN's notification: the Qaim flag (the large icon), and the flag
     * and name (in the phone's language) of the country [code] the traffic
     * leaves from, or "Connecting…" while it is unknown; a Stop action.
     */

    private fun notification(code: String): Notification {
        val state = when {
            code == NO_NETWORK -> getString(R.string.notification_no_network)
            // IR shows the Qaim flag (the large icon), not the emoji.
            code.equals("IR", true) -> Locale.Builder().setRegion(code).build().displayCountry
            code.length == 2 -> "${flag(code)}  ${Locale.Builder().setRegion(code).build().displayCountry}"
            else -> getString(R.string.notification_connecting)
        }
        // The speed beside the place, on the line shown when collapsed; the
        // proxy address (proxy mode) also while connecting, so the user sees
        // it is the proxy, not the VPN.
        val first = if (shownSpeed.isEmpty()) state else "$state  ·  $shownSpeed"
        val withProxy = if (shownProxy.isEmpty()) first else "$first\n${getString(R.string.notification_proxy, shownProxy)}"
        val text = privateDns?.let { "$withProxy\n${getString(R.string.private_dns_strict)}" } ?: withProxy
        val open = PendingIntent.getActivity(
            this, 0, Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_IMMUTABLE,
        )
        val stop = PendingIntent.getService(
            this, 1, Intent(this, CoreService::class.java).setAction(ACTION_STOP),
            PendingIntent.FLAG_IMMUTABLE,
        )
        val builder = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            Notification.Builder(this, CHANNEL)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this)
        }
        return builder
            .setSmallIcon(R.drawable.ic_stat_vpn)
            .setContentTitle(getString(R.string.app_name))
            .setContentText(text)
            .setStyle(Notification.BigTextStyle().bigText(text))
            .setContentIntent(open)
            .setLargeIcon(qaimFlag)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .addAction(Notification.Action.Builder(null, getString(R.string.notification_stop), stop).build())
            .setDeleteIntent(
                PendingIntent.getService(
                    this, 2, Intent(this, CoreService::class.java).setAction(ACTION_SHOW),
                    PendingIntent.FLAG_IMMUTABLE,
                ),
            )
            .build()
    }

    companion object {
        const val ACTION_STOP = "com.arman.firefoxvpn.STOP"
        const val STARTUP_CANCELLED = "VPN startup was cancelled"
        private const val ACTION_RECONNECT = "com.arman.firefoxvpn.RECONNECT"
        private const val ACTION_SHOW = "com.arman.firefoxvpn.SHOW"
        private const val PREFS = "vpn"
        private const val MODE = "app_mode"
        const val MODE_EXCLUDE = "exclude"
        const val MODE_INCLUDE = "include"

        private const val CONNECTION = "connection_mode"

        /** The whole phone goes through the VPN. */
        const val MODE_VPN = "vpn"

        /** No VPN: only apps set up to use the local proxy. */
        const val MODE_PROXY = "proxy"

        private const val NO_NETWORK = "-"

        /** The VPN service is in the foreground (Android's condition for stopping it). */
        @Volatile
        private var promoted = false

        /** Turned off before the service's first start command ran: it stops once in the foreground. */
        @Volatile
        private var stopWhenPromoted = false

        /**
         * Android's "Block connections without VPN" is on, as the running VPN
         * saw it: apps left out of it have no network (the routing page says so).
         */
        @Volatile
        var lockdown = false
            private set

        private const val SHOW_SPEED = "show_speed"

        /** Whether the notification shows the speed (off unless chosen). */
        fun showSpeed(context: Context) = prefs(context).getBoolean(SHOW_SPEED, false)

        fun setShowSpeed(context: Context, on: Boolean) {
            prefs(context).edit().putBoolean(SHOW_SPEED, on).apply()
        }

        /** "↓ 1.2 MB/s  ↑ 35 KB/s" from the core's "down,up" in bytes per second. */
        fun speedText(downUp: String): String {
            val parts = downUp.split(",")
            val down = parts.getOrNull(0)?.toLongOrNull() ?: 0
            val up = parts.getOrNull(1)?.toLongOrNull() ?: 0
            return "↓ ${rate(down)}  ↑ ${rate(up)}"
        }

        private fun rate(bytes: Long): String = when {
            bytes >= 1024 * 1024 -> String.format(Locale.US, "%.1f MB/s", bytes / 1048576.0)
            bytes >= 1024 -> "${bytes / 1024} KB/s"
            else -> "$bytes B/s"
        }

        fun connectionMode(context: Context): String =
            prefs(context).getString(CONNECTION, MODE_VPN) ?: MODE_VPN

        fun usesVpn(context: Context) = connectionMode(context) != MODE_PROXY

        /** Keeps the mode; a running service switches to it at once. */
        fun setConnectionMode(context: Context, mode: String) {
            prefs(context).edit().putString(CONNECTION, if (mode == MODE_PROXY) MODE_PROXY else MODE_VPN).apply()
            reconnect(context)
        }

        /** Apps left out of the VPN, by the user. */
        const val BYPASS = "bypass_apps"

        /** In MODE_INCLUDE, the only apps that use the VPN. */
        const val ONLY = "only_apps"

        /** The routing region's apps the user unchecked: never added again by themselves. */
        const val DECLINED = "declined_apps"

        /** When suggest last looked at the installed apps. */
        private const val SUGGESTED_AT = "suggested_at"

        /** How often suggest looks for newly installed apps of the region's list. */
        private const val SUGGEST_EVERY_MS = 3L * 24 * 60 * 60 * 1000

        /** How long the VPN runs before a later look (checkSuggested). */
        private const val SUGGEST_SETTLE_MS = 2L * 60 * 1000

        /** Where the looks at the installed apps run. */
        private val worker = Executors.newSingleThreadExecutor()

        /** Core initialization must not hold up onStartCommand's foreground promotion. */
        private val startupWorker = Executors.newSingleThreadExecutor()

        @Volatile
        private var startupRequested = false

        val isStarting: Boolean get() = startupRequested

        @Volatile
        private var startupGeneration = 0L

        /** Accessed on the main thread; guards duplicate service start callbacks. */
        private var startupWorkerGeneration: Long? = null

        /** MethodChannel, tile, and widget callers waiting for this startup. */
        private val pendingStartCallbacks = mutableListOf<(String?) -> Unit>()

        /** The user has a choice of bypassed apps (or the first look made one). */
        fun hasAppChoice(context: Context) = prefs(context).contains(BYPASS)

        /** suggest would look now. */
        fun suggestDue(context: Context) =
            System.currentTimeMillis() - prefs(context).getLong(SUGGESTED_AT, 0) >= SUGGEST_EVERY_MS

        private fun prefs(context: Context) = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)

        fun appMode(context: Context): String = prefs(context).getString(MODE, MODE_EXCLUDE) ?: MODE_EXCLUDE

        fun appSet(context: Context, key: String): Set<String> = prefs(context).getStringSet(key, emptySet()) ?: emptySet()

        const val ROUTING_ENABLED = "routing_enabled"

        fun routingEnabled(context: Context): Boolean {
            val p = prefs(context)
            if (p.contains(ROUTING_ENABLED)) {
                return p.getBoolean(ROUTING_ENABLED, false)
            }
            return p.getString(MODE, MODE_EXCLUDE) == MODE_INCLUDE ||
                    (p.getStringSet(BYPASS, emptySet())?.isNotEmpty() == true)
        }

        /**
         * The phone's own settings for the log, beside the core's settings
         * line: VPN or proxy alone, which apps the VPN takes (counts, no
         * names), and whether Android may stop the app to save battery.
         */
        fun noteSettings(context: Context) {
            try {
                val apps = when {
                    !routingEnabled(context) -> "all"
                    appMode(context) == MODE_INCLUDE -> "only(${appSet(context, ONLY).size})"
                    else -> "bypass(${appSet(context, BYPASS).size})"
                }
                val power = context.getSystemService(PowerManager::class.java)
                val battery = if (power?.isIgnoringBatteryOptimizations(context.packageName) == true) "unrestricted" else "optimized"
                CrashReport.note("settings mode=${connectionMode(context)} apps=$apps battery=$battery")
            } catch (_: Throwable) {
            }
        }

        fun setRoutingEnabled(context: Context, on: Boolean) {
            val p = prefs(context)
            if (p.contains(ROUTING_ENABLED) && p.getBoolean(ROUTING_ENABLED, false) == on) return
            p.edit().putBoolean(ROUTING_ENABLED, on).apply()
            reconnect(context)
        }

        /** Keeps the app choice: the mode and the sets. */
        fun setAppRouting(context: Context, mode: String, sets: Map<String, Set<String>>) {
            synchronized(appChoiceLock) {
                val edit = prefs(context).edit().putString(MODE, mode)
                for ((key, packages) in sets) edit.putStringSet(key, packages)
                edit.apply()
            }
        }

        /** suggest and setAppRouting read and write the same sets. */
        private val appChoiceLock = Any()

        /**
         * Keeps the routing region's suggested apps (core/routing) among the
         * bypassed ones: those installed are added, unless the user
         * unchecked them (DECLINED), and those no longer installed leave the
         * list. It looks at most every 3 days, unless [force] (the routing
         * page opens). Reports whether the bypassed apps changed.
         */
        fun suggest(context: Context, force: Boolean = false): Boolean {
            return synchronized(appChoiceLock) { suggestLocked(context, force) }
        }

        private fun suggestLocked(context: Context, force: Boolean): Boolean {
            val p = prefs(context)
            val now = System.currentTimeMillis()
            if (!force && now - p.getLong(SUGGESTED_AT, 0) < SUGGEST_EVERY_MS) return false
            val region = regionAppList().toSet()
            // The list comes with the core: look again once it is there.
            if (region.isEmpty()) return false
            val installed = installedPackages(context)
            val before = appSet(context, BYPASS)
            val (after, declined) = nextBypass(
                before, region, installed, appSet(context, DECLINED),
                migrating = !p.contains(SUGGESTED_AT) && p.contains(BYPASS),
            )
            p.edit()
                .putStringSet(BYPASS, after)
                .putStringSet(DECLINED, declined)
                .putLong(SUGGESTED_AT, now)
                .apply()
            return after != before
        }

        /** The packages installed on the phone. */
        private fun installedPackages(context: Context): Set<String> {
            @Suppress("DEPRECATION")
            return context.packageManager.getInstalledApplications(0).map { it.packageName }.toSet()
        }

        /** The routing region's suggested apps (core/routing). */
        fun regionAppList(): List<String> =
            if (mobile.Mobile.running()) mobile.Mobile.directApps().lines().filter { it.isNotBlank() } else emptyList()

        /** Sets the VPN interface up again, if on, with the current settings. */
        fun reconnect(context: Context) {
            if (!on) return
            context.startService(Intent(context, CoreService::class.java).setAction(ACTION_RECONNECT))
        }
        private const val CHANNEL = "status"
        private const val OLD_CHANNEL = "core"
        private const val NOTIFICATION_ID = 1
        private const val TAG = "CoreService"

        private const val COUNTRY_POLL_MS = 3000L
        private const val SPEED_POLL_MS = 2000L

        /** A country's flag emoji: its code in regional indicator letters. */
        fun flag(code: String): String =
            code.uppercase().filter { it in 'A'..'Z' }
                .map { String(Character.toChars(0x1F1E6 + (it - 'A'))) }
                .joinToString("")

        /** The VPN interface's MTU, which the tunnel gets too. */
        private const val MTU = 1280 // WARP carries 1280; bigger UDP is lost there

        /** The core was last told that no network is connected. */
        @Volatile
        private var reportedDown = false

        /** The network the core was last told of (null: none yet in this process). */
        @Volatile
        private var reportedNetwork: Network? = null

        /** The VPN is on: the service runs. */
        @Volatile
        var on = false
            private set

        /**
         * On and through: the core confirmed the connection (Mobile.confirmed)
         * and the exit country is known (the notification shows it). On but
         * not [connected] is "Connecting…", for the widget.
         */
        @Volatile
        var connected = false
            private set

        /** The core's data folder: accounts, settings, logs, the local token. */
        fun dataDir(context: Context): File = File(context.filesDir, "core")

        /**
         * Turns the proxy on, and in VPN mode the VPN. For the VPN the user
         * must have given the permission ([VpnService.prepare] returns
         * null). [onComplete] receives null on success or the startup error;
         * the call can still throw if Android refuses to start the service.
         */
        fun turnOn(context: Context, onComplete: ((String?) -> Unit)? = null) {
            if (on) {
                onComplete?.invoke(null)
                return
            }
            if (onComplete != null) pendingStartCallbacks.add(onComplete)
            if (startupRequested) return
            if (stopWhenPromoted) {
                // The start command still on its way serves this start instead.
                stopWhenPromoted = false
                startupRequested = true
                startupGeneration++
                return
            }
            startupRequested = true
            startupGeneration++
            val intent = Intent(context, CoreService::class.java)
            try {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    context.startForegroundService(intent)
                } else {
                    context.startService(intent)
                }
            } catch (e: Exception) {
                startupRequested = false
                startupGeneration++
                if (onComplete != null) pendingStartCallbacks.remove(onComplete)
                throw e
            }
            // Started from the app too: the widget and tile show "connecting",
            // so a tap on them cancels this start rather than seeming to turn on.
            QuickTile.refresh(context)
            ConnectWidget.updateAll(context)
        }

        /** Ends the VPN's tunnel and its device, and the core's side of it. */
        private fun stopTunnel() {
            Tun2Socks.stop()
            mobile.Mobile.stopTun()
        }

        /**
         * Turns the VPN and the proxy off; the core keeps its API. [reason]
         * goes into the core's log ("android: VPN turned off reason=...").
         */
        fun turnOff(context: Context, reason: String) {
            CrashReport.noteOrKeep(context, "VPN turned off reason=$reason")
            // Stopping a service started for the foreground before it got
            // there makes Android kill the whole app: it stops itself then.
            val early = startupRequested && !promoted
            cancelPendingStart(STARTUP_CANCELLED)
            stopTunnel()
            if (mobile.Mobile.running()) mobile.Mobile.setOn(false)
            on = false
            connected = false
            if (early) stopWhenPromoted = true else context.stopService(Intent(context, CoreService::class.java))
            QuickTile.refresh(context)
            ConnectWidget.updateAll(context)
        }

        private fun cancelPendingStart(reason: String) {
            if (!startupRequested) return
            startupRequested = false
            startupGeneration++
            finishStart(reason)
        }

        private fun finishStart(error: String?) {
            val callbacks = pendingStartCallbacks.toList()
            pendingStartCallbacks.clear()
            for (callback in callbacks) {
                try {
                    callback(error)
                } catch (e: Exception) {
                    Log.w(TAG, "a VPN startup callback failed", e)
                }
            }
        }

        /** Starts the core, with the proxy [on] or off, if it does not run. */
        @Synchronized
        fun startCore(context: Context, on: Boolean): String? {
            CrashReport.install(context)
            if (mobile.Mobile.running()) return null
            CrashReport.collectExits(context)
            CrashReport.collectLog(context)
            if ((context.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE) != 0) {
                importFromComputer(context)
            } else {
                // Shared storage is writable by other apps on older Android:
                // a release build never takes data from there.
                File(context.getExternalFilesDir(null), "import").takeIf { it.exists() }?.deleteRecursively()
            }
            return try {
                // The phone's time zone: Go keeps UTC on Android, and a day
                // of data usage would start at UTC midnight.
                java.util.TimeZone.getDefault().let {
                    mobile.Mobile.setTimeZone(it.id, it.getOffset(System.currentTimeMillis()) / 1000)
                }
                // The WARP engine ships as libaether.so, an executable the
                // core runs (internal/warp); Android unpacks it here.
                mobile.Mobile.setWarpEngine(
                    File(context.applicationInfo.nativeLibraryDir, "libaether.so").absolutePath,
                )
                mobile.Mobile.start(dataDir(context).absolutePath, on)
                CrashReport.noteDevice(context)
                noteSettings(context)
                null
            } catch (e: Exception) {
                Log.e(TAG, "the core did not start", e)
                e.message ?: e.javaClass.simpleName
            }
        }

        /**
         * Takes a data folder copied from the computer (adb push to the
         * app's external files dir, `import/`): the accounts and the core's
         * settings, so the phone needs no new sign-in. A development aid in
         * debug builds only, until the app has its own export and import;
         * the copy is deleted.
         */
        private fun importFromComputer(context: Context) {
            val source = File(context.getExternalFilesDir(null), "import")
            if (!source.isDirectory) return
            val target = dataDir(context).apply { mkdirs() }
            try {
                for (name in listOf("config.json", "state.json", "selection.json")) {
                    val file = File(source, name)
                    if (file.isFile) file.copyTo(File(target, name), overwrite = true)
                }
                File(source, "accounts").takeIf { it.isDirectory }
                    ?.copyRecursively(File(target, "accounts"), overwrite = true)
                Log.i(TAG, "imported the data copied from the computer")
            } catch (e: Exception) {
                Log.e(TAG, "the import failed", e)
            } finally {
                source.deleteRecursively()
            }
        }

        @Synchronized
        fun stopCore() {
            Tun2Socks.stop()
            if (mobile.Mobile.running()) mobile.Mobile.stop()
        }

        /**
         * Stops the core off the UI thread (its shutdown can take 15s), after
         * any startup queued before it, unless the VPN was turned on meanwhile.
         */
        fun stopCoreWhenOff() = startupWorker.execute {
            if (!on && !startupRequested) stopCore()
        }
    }
}

/**
 * suggest's arithmetic: the bypassed apps and the declined ones after a look.
 * The routing region's installed apps join [before] unless the user declined
 * them; the region's apps no longer installed leave it. [migrating]: from a
 * version that suggested the whole list once, so what the user unchecked
 * then counts as declined.
 */
internal fun nextBypass(
    before: Set<String>,
    region: Set<String>,
    installed: Set<String>,
    declined: Set<String>,
    migrating: Boolean,
): Pair<Set<String>, Set<String>> {
    val kept = if (migrating) declined + (region intersect installed) - before else declined
    return Pair(before - (region - installed) + ((region intersect installed) - kept), kept)
}
