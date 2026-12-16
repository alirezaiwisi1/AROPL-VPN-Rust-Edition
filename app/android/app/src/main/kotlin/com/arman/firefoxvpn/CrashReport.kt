package com.arman.firefoxvpn

import android.app.ActivityManager
import android.app.ApplicationExitInfo
import android.content.Context
import android.os.Build
import java.io.File
import java.io.PrintWriter
import java.io.StringWriter
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/**
 * Keeps what ended the app's process for the core's log: an uncaught Java
 * exception, and the exits Android recorded (a native crash, an ANR, the
 * system killing the app). The core writes the file into its log at its
 * next start (core/mobile/crash.go), which is what users send.
 */
object CrashReport {
    private const val FILE = "crash-app.txt"
    private const val PREFS = "crash_report"
    private const val SEEN = "last_exit"
    private const val LOG_FILE = "android-log.txt"
    private const val LOG_SEEN = "last_log"
    private const val LOG_WINDOW_MS = 30 * 60_000L
    private const val LOG_TIMEOUT_MS = 3_000L
    private const val LOG_LINES = 250
    private val USER_CLEANS = listOf("SwipeUpClean", "OneKeyClean")
    private var installed = false

    /** Catches uncaught Java exceptions from here on, once per process. */
    @Synchronized
    fun install(context: Context) {
        if (installed) return
        installed = true
        val app = context.applicationContext
        val previous = Thread.getDefaultUncaughtExceptionHandler()
        Thread.setDefaultUncaughtExceptionHandler { thread, error ->
            try {
                val trace = StringWriter().also { error.printStackTrace(PrintWriter(it)) }
                append(app, "uncaught exception in thread ${thread.name} at ${now()}\n$trace")
            } catch (_: Throwable) {
            }
            previous?.uncaughtException(thread, error)
        }
    }

    /** Adds the exits Android recorded since the last look (Android 11+). */
    fun collectExits(context: Context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return
        try {
            val am = context.getSystemService(ActivityManager::class.java) ?: return
            val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            val seen = prefs.getLong(SEEN, 0L)
            val exits = am.getHistoricalProcessExitReasons(context.packageName, 0, 5)
                .filter { it.timestamp > seen }
                .sortedBy { it.timestamp }
            if (exits.isEmpty()) return
            prefs.edit().putLong(SEEN, exits.last().timestamp).apply()
            val report = StringBuilder()
            for (exit in exits) {
                if (closedByUser(exit) || updated(exit)) continue
                report.append("process exit at ${time(exit.timestamp)}: ${reason(exit.reason)}")
                    .append(" status=${exit.status} importance=${exit.importance}")
                    .append(" pss=${exit.pss}kB rss=${exit.rss}kB")
                    .append(" android=${Build.VERSION.SDK_INT} device=${Build.MANUFACTURER} ${Build.MODEL}\n")
                exit.description?.let { report.append("description: $it\n") }
                if (exit.reason == ApplicationExitInfo.REASON_ANR ||
                    exit.reason == ApplicationExitInfo.REASON_CRASH_NATIVE
                ) {
                    trace(exit)?.let { report.append(it) }
                }
            }
            if (report.isNotEmpty()) append(context, report.toString())
        } catch (e: Throwable) {
            append(context, "reading the exit reasons failed: $e\n")
        }
    }

    /**
     * An exit the person caused, which is no crash: a force stop, or the
     * app swiped away from the recent apps or cleared with the rest (Xiaomi
     * reports those as "other" with SwipeUpClean or OneKeyClean).
     */
    private fun closedByUser(exit: ApplicationExitInfo): Boolean {
        if (exit.reason == ApplicationExitInfo.REASON_USER_REQUESTED ||
            exit.reason == ApplicationExitInfo.REASON_USER_STOPPED
        ) {
            return true
        }
        val description = exit.description ?: return false
        return exit.reason == ApplicationExitInfo.REASON_OTHER &&
            USER_CLEANS.any { description.contains(it, ignoreCase = true) }
    }

    /**
     * An exit for installing a new version, which is no crash: the package
     * changed (15) or was updated (16). By number, as the constants
     * (REASON_PACKAGE_STATE_CHANGE, REASON_PACKAGE_UPDATED) are newer than
     * the SDK some builds use.
     */
    private fun updated(exit: ApplicationExitInfo): Boolean = exit.reason == 15 || exit.reason == 16

    /**
     * In a diagnostic build, this app's lines at error level and above that
     * Android's log kept since the last start (an app reads only its own):
     * on Android 10 and older the one place a native crash's backtrace can
     * be read from. The core logs them at its start (core/mobile/crash.go).
     */
    fun collectLog(context: Context) {
        try {
            if (!mobile.Mobile.diagnostic()) return
            val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            val now = System.currentTimeMillis()
            val since = maxOf(prefs.getLong(LOG_SEEN, 0L), now - LOG_WINDOW_MS)
            prefs.edit().putLong(LOG_SEEN, now).apply()
            val stamp = SimpleDateFormat("MM-dd HH:mm:ss.SSS", Locale.US).format(Date(since))
            val process = ProcessBuilder(
                "logcat", "-d", "-v", "threadtime", "-b", "crash", "-b", "main", "-b", "system",
                "-T", stamp, "*:E",
            ).redirectErrorStream(true).start()
            // logcat -d ends by itself; this keeps a stuck one from holding the start.
            val watchdog = Thread {
                try {
                    Thread.sleep(LOG_TIMEOUT_MS)
                    process.destroy()
                } catch (_: InterruptedException) {
                }
            }.apply { isDaemon = true; start() }
            val lines = ArrayDeque<String>()
            process.inputStream.bufferedReader().useLines { all ->
                for (line in all) {
                    lines.addLast(line)
                    if (lines.size > LOG_LINES) lines.removeFirst()
                }
            }
            watchdog.interrupt()
            if (lines.isEmpty()) return
            val text = lines.joinToString("\n", postfix = "\n")
            File(CoreService.dataDir(context).apply { mkdirs() }, LOG_FILE).appendText(text)
        } catch (e: Throwable) {
            append(context, "reading Android's log failed: $e\n")
        }
    }

    /**
     * The trace Android kept: text for an ANR; for a native crash a
     * tombstone in protobuf, of which the readable strings are kept (the
     * signal, the libraries and functions of the backtrace).
     */
    private fun trace(exit: ApplicationExitInfo): String? {
        val bytes = try {
            exit.traceInputStream?.use { it.readBytes() }
        } catch (_: Throwable) {
            null
        } ?: return null
        if (exit.reason == ApplicationExitInfo.REASON_ANR) {
            return String(bytes, Charsets.UTF_8).lines().take(150).joinToString("\n", postfix = "\n")
        }
        val strings = mutableListOf<String>()
        val run = StringBuilder()
        for (b in bytes) {
            val c = b.toInt() and 0xff
            if (c in 0x20..0x7e) {
                run.append(c.toChar())
                continue
            }
            if (run.length >= 6) strings.add(run.toString())
            run.setLength(0)
        }
        if (run.length >= 6) strings.add(run.toString())
        return strings.distinct().take(150).joinToString("\n", prefix = "tombstone strings:\n", postfix = "\n")
    }

    private fun reason(code: Int): String = when (code) {
        ApplicationExitInfo.REASON_ANR -> "ANR"
        ApplicationExitInfo.REASON_CRASH -> "crash (Java)"
        ApplicationExitInfo.REASON_CRASH_NATIVE -> "crash (native)"
        ApplicationExitInfo.REASON_DEPENDENCY_DIED -> "dependency died"
        ApplicationExitInfo.REASON_EXCESSIVE_RESOURCE_USAGE -> "excessive resource usage"
        ApplicationExitInfo.REASON_EXIT_SELF -> "exit self"
        ApplicationExitInfo.REASON_INITIALIZATION_FAILURE -> "initialization failure"
        ApplicationExitInfo.REASON_LOW_MEMORY -> "low memory"
        ApplicationExitInfo.REASON_OTHER -> "other"
        ApplicationExitInfo.REASON_PERMISSION_CHANGE -> "permission change"
        ApplicationExitInfo.REASON_SIGNALED -> "signaled"
        ApplicationExitInfo.REASON_USER_STOPPED -> "user stopped"
        else -> "reason $code"
    }

    /** Writes [message] into the core's log, while the core runs. */
    fun note(message: String) {
        try {
            if (mobile.Mobile.running()) mobile.Mobile.note(message)
        } catch (_: Throwable) {
        }
    }

    /**
     * [note], or, while the core does not run (it stopped, or never
     * started), kept for its next start, which writes it into the log.
     */
    fun noteOrKeep(context: Context, message: String) {
        try {
            if (mobile.Mobile.running()) mobile.Mobile.note(message) else append(context, "${now()} android: $message\n")
        } catch (_: Throwable) {
        }
    }

    /** The device, for the log: who made it, Android, the processor, memory. */
    fun noteDevice(context: Context) {
        try {
            val am = context.getSystemService(ActivityManager::class.java)
            val mem = ActivityManager.MemoryInfo().also { am?.getMemoryInfo(it) }
            val info = context.packageManager.getPackageInfo(context.packageName, 0)
            @Suppress("DEPRECATION")
            val code = if (Build.VERSION.SDK_INT >= 28) info.longVersionCode else info.versionCode.toLong()
            note(
                "device ${Build.MANUFACTURER} ${Build.MODEL} android=${Build.VERSION.RELEASE} sdk=${Build.VERSION.SDK_INT}" +
                    " abi=${Build.SUPPORTED_ABIS.firstOrNull()} ram=${mem.totalMem shr 20}MB" +
                    " free=${mem.availMem shr 20}MB low_ram=${am?.isLowRamDevice} app=${info.versionName} ($code)",
            )
        } catch (_: Throwable) {
        }
    }

    /** A memory warning from Android ([android.content.ComponentCallbacks2]). */
    fun noteTrim(where: String, level: Int) {
        val name = when (level) {
            5 -> "running moderate"
            10 -> "running low"
            15 -> "running critical"
            20 -> "ui hidden"
            40 -> "background"
            60 -> "moderate"
            80 -> "complete"
            else -> "level $level"
        }
        // The UI going to the background is routine; the rest is pressure.
        if (level != 20) note("memory warning from Android in $where: $name")
    }

    private fun append(context: Context, text: String) {
        val dir = CoreService.dataDir(context).apply { mkdirs() }
        File(dir, FILE).appendText(text)
    }

    private fun now() = time(System.currentTimeMillis())

    private fun time(ms: Long) =
        SimpleDateFormat("yyyy-MM-dd HH:mm:ss", Locale.US).format(Date(ms))
}
