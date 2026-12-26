package com.mono.mobile

import android.app.Application
import android.content.Context
import android.content.res.AssetManager
import com.mono.mobile.core.PluginPackages
import java.io.File
import java.io.IOException

/** The plugins that come with the app; the core installs them when it first starts. */
private class Packages(private val assets: AssetManager) : PluginPackages {
    override fun read(name: String): ByteArray? = try {
        assets.open("plugins/$name").use { it.readBytes() }
    } catch (_: IOException) {
        null
    }
}

/** The process-wide player. */
object Mono {
    private var started: MonoPlayer? = null

    val player: MonoPlayer get() = checkNotNull(started) { "Mono.start was not called" }

    /** Safe to call again: the service and the screen may each come first. Main thread only. */
    fun start(context: Context) {
        if (started != null) return
        val app = context.applicationContext as Application
        Language.apply(app)
        UsbDac.init(app)
        NativeContext.init(app)
        val player = MonoPlayer(File(app.filesDir, "mono").path, Packages(app.assets))
        started = player
        Updates.start(app, player.core)
        UsbDac.watch(player.core::outputsChanged)
        UsbDac.watchOutput(player.core::setOutputName)
    }
}
