package com.mono.mobile

import android.app.Application
import java.io.File

class MonoApplication : Application() {
    lateinit var player: MonoPlayer
        private set

    override fun onCreate() {
        super.onCreate()
        NativeContext.init(this)
        player = MonoPlayer(File(filesDir, "mono").path)
    }
}
