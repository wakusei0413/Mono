package com.mono.mobile

import android.app.PendingIntent
import android.content.Intent
import android.net.wifi.WifiManager
import android.os.PowerManager
import androidx.annotation.OptIn
import androidx.media3.common.util.UnstableApi
import androidx.media3.session.MediaSession
import androidx.media3.session.MediaSessionService
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch

/** Keeps the process alive while music plays and publishes the media session. */
@OptIn(UnstableApi::class)
class PlaybackService : MediaSessionService() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private lateinit var mono: MonoPlayer
    private lateinit var player: SessionPlayer
    private lateinit var focus: AudioFocus
    private lateinit var wakeLock: PowerManager.WakeLock
    private lateinit var wifiLock: WifiManager.WifiLock
    private var session: MediaSession? = null
    private var playing = false

    override fun onCreate() {
        super.onCreate()
        Mono.start(this)
        mono = Mono.player
        player = SessionPlayer(mono)
        focus = AudioFocus(this, mono)
        wakeLock = getSystemService(PowerManager::class.java)
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "mono:playback")
            .apply { setReferenceCounted(false) }
        @Suppress("DEPRECATION")
        wifiLock = applicationContext.getSystemService(WifiManager::class.java)
            .createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "mono:streaming")
            .apply { setReferenceCounted(false) }
        val open = PendingIntent.getActivity(
            this, 0, packageManager.getLaunchIntentForPackage(packageName) ?: Intent(), PendingIntent.FLAG_IMMUTABLE,
        )
        session = MediaSession.Builder(this, player).setSessionActivity(open).build()
        scope.launch { UsbDac.wireless.collect { holdWifi() } }
        scope.launch {
            var active = false
            mono.playback.collect { playback ->
                if (playback.active != active) {
                    active = playback.active
                    holdLocks(active)
                    focus.onActiveChanged(active)
                }
                player.refresh()
            }
        }
    }

    private fun holdLocks(active: Boolean) {
        if (active) {
            wakeLock.acquire(MAX_WAKE_MS)
        } else if (wakeLock.isHeld) {
            wakeLock.release()
        }
        playing = active
        holdWifi()
    }

    /**
     * Wi-Fi that never rests takes the antenna away from Bluetooth where both share 2.4 GHz.
     * Songs download far ahead of the music, so Bluetooth goes first.
     */
    private fun holdWifi() {
        val hold = playing && !UsbDac.wireless.value
        if (hold == wifiLock.isHeld) return
        if (hold) wifiLock.acquire() else wifiLock.release()
    }

    override fun onGetSession(controllerInfo: MediaSession.ControllerInfo) = session

    override fun onTaskRemoved(rootIntent: Intent?) {
        mono.core.save()
        if (!mono.playback.value.active) stopSelf()
    }

    override fun onDestroy() {
        scope.cancel()
        // Without the service Android would soon freeze the process mid-song.
        if (mono.playback.value.active) mono.pause()
        holdLocks(false)
        focus.close()
        session?.release()
        session = null
        player.release()
        super.onDestroy()
    }

    private companion object {
        const val MAX_WAKE_MS = 12 * 60 * 60 * 1000L
    }
}
