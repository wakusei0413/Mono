package com.mono.mobile

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager

/**
 * Pauses for calls, other players and unplugged headphones. Short notification
 * sounds need nothing here: Android lowers our volume by itself.
 */
class AudioFocus(private val context: Context, private val mono: MonoPlayer) {
    private val manager = context.getSystemService(AudioManager::class.java)
    private var held = false
    private var resumeOnGain = false

    private val request = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
        .setAudioAttributes(
            AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_MEDIA)
                .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                .build(),
        )
        .setOnAudioFocusChangeListener(::onFocusChange)
        .build()

    private val unplugged = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            if (mono.playback.value.active) mono.core.pause()
        }
    }

    init {
        context.registerReceiver(unplugged, IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY))
    }

    /** Call whenever playback starts or stops. */
    fun onActiveChanged(active: Boolean) {
        if (active) {
            resumeOnGain = false
            if (!held) {
                held = manager.requestAudioFocus(request) == AudioManager.AUDIOFOCUS_REQUEST_GRANTED
                if (!held) mono.core.pause()
            }
        } else if (held && !resumeOnGain) {
            release()
        }
    }

    private fun onFocusChange(change: Int) {
        when (change) {
            AudioManager.AUDIOFOCUS_GAIN -> if (resumeOnGain) {
                resumeOnGain = false
                mono.core.play()
            }
            AudioManager.AUDIOFOCUS_LOSS_TRANSIENT -> if (mono.playback.value.active) {
                resumeOnGain = true
                mono.core.pause()
            }
            AudioManager.AUDIOFOCUS_LOSS -> {
                resumeOnGain = false
                held = false
                mono.core.pause()
            }
        }
    }

    private fun release() {
        manager.abandonAudioFocusRequest(request)
        held = false
    }

    fun close() {
        context.unregisterReceiver(unplugged)
        release()
    }
}
