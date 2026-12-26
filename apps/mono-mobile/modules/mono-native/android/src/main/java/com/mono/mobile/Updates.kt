package com.mono.mobile

import android.annotation.SuppressLint
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.content.pm.PackageManager
import android.net.ConnectivityManager
import android.net.Uri
import android.provider.Settings
import android.util.Log
import androidx.core.content.FileProvider
import androidx.core.content.edit
import com.mono.mobile.core.MonoCore
import com.mono.mobile.core.UpdateKind
import com.mono.mobile.core.UpdateState
import com.mono.mobile.core.UpdateStatus
import java.io.File
import java.util.concurrent.Executors
import java.util.zip.ZipInputStream

/**
 * Puts updates in place. The core finds, downloads and verifies them.
 *
 * A new interface is unpacked next to the running one and used from the next start on. Until it
 * has shown that it works there is a way back: after a crash, or [TRIES] starts that never got
 * that far, the one before runs again. A new app goes to the system's installer.
 *
 * Only released apps name their native half in the manifest (`plugins/stable`); the others get
 * their interface from the development server.
 */
@SuppressLint("StaticFieldLeak") // The application's.
object Updates {
    private const val TAG = "MonoUpdates"
    private const val RUNTIME = "com.mono.mobile.RUNTIME"
    private const val BUNDLE = "index.android.bundle"
    private const val TRIES = 2

    private const val INSTALLED = "installed"
    private const val CURRENT = "current"
    private const val PREVIOUS = "previous"
    private const val NEXT = "next"
    private const val WORKS = "works"
    private const val STARTS = "starts"
    private const val FAILED = "failed"

    private lateinit var app: Context
    private val prefs: SharedPreferences by lazy { app.getSharedPreferences("updates", Context.MODE_PRIVATE) }
    private val interfaces get() = File(app.filesDir, "interfaces")

    /** Unpacks away from the core's thread, and keeps the states in order. */
    private val worker = Executors.newSingleThreadExecutor()

    private fun runtime(context: Context): String? =
        context.packageManager.getApplicationInfo(context.packageName, PackageManager.GET_META_DATA).metaData?.getString(RUNTIME)

    private fun bundle(version: String) = File(interfaces, "$version/$BUNDLE")

    /** The interface to start now, or null for the one in the app. Asked once for every start. */
    @Synchronized
    fun interfaceToStart(context: Context): String? {
        app = context.applicationContext
        runtime(app) ?: return null
        val installed = app.packageManager.getPackageInfo(app.packageName, 0).lastUpdateTime
        if (prefs.getLong(INSTALLED, 0) != installed) {
            // A new app brings its own interface, and maybe another native half.
            prefs.edit(commit = true) { clear().putLong(INSTALLED, installed) }
            interfaces.deleteRecursively()
        }
        val works = prefs.getBoolean(WORKS, true)
        val next = prefs.getString(NEXT, null)
        if (next != null) {
            prefs.edit(commit = true) {
                if (works) putString(PREVIOUS, prefs.getString(CURRENT, null))
                putString(CURRENT, next).remove(NEXT).putBoolean(WORKS, false).putInt(STARTS, 1)
            }
        } else if (!works) {
            val starts = prefs.getInt(STARTS, 0)
            if (starts >= TRIES) giveUp() else prefs.edit(commit = true) { putInt(STARTS, starts + 1) }
        }
        val file = bundle(prefs.getString(CURRENT, null) ?: return null)
        if (file.isFile) return file.path
        prefs.edit(commit = true) { remove(CURRENT).remove(PREVIOUS).putBoolean(WORKS, true) }
        return null
    }

    /** JavaScript broke down. */
    @Synchronized
    fun crashed() {
        if (::app.isInitialized && !prefs.getBoolean(WORKS, true)) giveUp()
    }

    private fun giveUp() {
        val broken = prefs.getString(CURRENT, null) ?: return
        Log.w(TAG, "Interface $broken does not start")
        prefs.edit(commit = true) {
            putStringSet(FAILED, prefs.getStringSet(FAILED, null).orEmpty() + broken)
            putString(CURRENT, prefs.getString(PREVIOUS, null)).remove(PREVIOUS).putBoolean(WORKS, true)
        }
    }

    @Synchronized
    fun confirm() {
        if (!::app.isInitialized || prefs.getBoolean(WORKS, true)) return
        prefs.edit(commit = true) { putBoolean(WORKS, true).remove(PREVIOUS) }
        val kept = setOf(prefs.getString(CURRENT, null), prefs.getString(NEXT, null))
        interfaces.listFiles()?.filter { it.name !in kept }?.forEach(File::deleteRecursively)
    }

    fun start(context: Context, core: MonoCore) {
        app = context.applicationContext
        val runtime = runtime(app) ?: return
        // `adb shell setprop debug.mono.updates http://…` tries a release before it is published.
        val test = runCatching {
            Runtime.getRuntime().exec(arrayOf("getprop", "debug.mono.updates")).inputStream.bufferedReader().readText().trim()
        }.getOrNull()
        core.startUpdates(runtime, File(app.filesDir, "updates").path, test?.ifEmpty { null })
        report(core)
    }

    /** Tells the core what runs, as it decides what is newer. */
    fun report(core: MonoCore) {
        if (runtime(app) == null) return
        core.interfaceStarted(prefs.getString(CURRENT, null), prefs.getStringSet(FAILED, null).orEmpty().sorted())
    }

    fun version(context: Context): String? =
        context.applicationContext.let { app = it; prefs.getString(CURRENT, null) } ?: context.packageManager.getPackageInfo(context.packageName, 0).versionName

    /** Hands `update` on once it can be used. */
    fun receive(core: MonoCore, update: UpdateState, show: (UpdateState) -> Unit) = worker.execute {
        val status = update.status
        if (status is UpdateStatus.Available && update.autoDownload && (update.kind == UpdateKind.INTERFACE || !metered())) core.downloadUpdate()
        if (status is UpdateStatus.Ready && update.kind == UpdateKind.INTERFACE) {
            try {
                unpack(File(status.path), update.version!!)
            } catch (e: Exception) {
                Log.e(TAG, "Interface ${update.version} could not be unpacked", e)
                return@execute core.updateFailed()
            }
        }
        show(update)
    }

    /** The whole app is too much for mobile data nobody was asked about. */
    private fun metered() = app.getSystemService(ConnectivityManager::class.java).isActiveNetworkMetered

    private fun unpack(archive: File, version: String) {
        if (prefs.getString(NEXT, null) == version) return
        val folder = File(interfaces, version)
        folder.deleteRecursively()
        ZipInputStream(archive.inputStream().buffered()).use { zip ->
            generateSequence { zip.nextEntry }.filterNot { it.isDirectory }.forEach { entry ->
                val file = File(folder, entry.name)
                require(file.canonicalPath.startsWith(folder.canonicalPath + File.separator)) { "Outside of the folder: ${entry.name}" }
                file.parentFile!!.mkdirs()
                file.outputStream().use(zip::copyTo)
            }
        }
        require(bundle(version).isFile) { "No $BUNDLE" }
        synchronized(this) { prefs.edit(commit = true) { putString(NEXT, version) } }
        archive.delete()
    }

    /** Waits until Android was told that Mono may install it. */
    private var asked: String? = null

    /** Opens the installer, or first the place where Android wants to be told that Mono may. */
    fun install(activity: Activity, path: String): Boolean {
        if (!activity.packageManager.canRequestPackageInstalls()) {
            asked = path
            activity.startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${activity.packageName}")))
            return false
        }
        val uri = FileProvider.getUriForFile(activity, "${activity.packageName}.updates", File(path))
        activity.startActivity(
            Intent(Intent.ACTION_VIEW).setDataAndType(uri, "application/vnd.android.package-archive").addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION),
        )
        return true
    }

    /** Goes on where [install] had to ask, unless the answer was no. */
    fun resume(activity: Activity) {
        val path = asked ?: return
        asked = null
        if (activity.packageManager.canRequestPackageInstalls() && File(path).isFile) install(activity, path)
    }
}

/** Of its own class, since libraries bring providers too. */
class UpdateProvider : FileProvider()
