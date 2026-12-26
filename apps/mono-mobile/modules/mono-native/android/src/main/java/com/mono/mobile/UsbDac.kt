package com.mono.mobile

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioMixerAttributes
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Log
import androidx.annotation.RequiresApi

/**
 * Android 14 can leave the samples for a USB DAC alone: no mixing, no resampling.
 * The Rust output asks for it right before it opens its stream.
 */
object UsbDac {
    private lateinit var manager: AudioManager
    private var claimed: AudioDeviceInfo? = null

    // What an AAudio stream has unless told otherwise: the two must match.
    private val music = AudioAttributes.Builder()
        .setUsage(AudioAttributes.USAGE_MEDIA)
        .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
        .build()

    fun init(context: Context) {
        manager = context.getSystemService(AudioManager::class.java)
    }

    /** Calls [changed] whenever a DAC comes or goes. */
    fun watch(changed: () -> Unit) = manager.registerAudioDeviceCallback(object : AudioDeviceCallback() {
        override fun onAudioDevicesAdded(added: Array<AudioDeviceInfo>) = check(added)
        override fun onAudioDevicesRemoved(removed: Array<AudioDeviceInfo>) = check(removed)
        private fun check(devices: Array<AudioDeviceInfo>) {
            if (devices.any(::isDac)) changed()
        }
    }, null)

    /** Calls [changed] with the name of the device that plays music, now and whenever it is another one. */
    fun watchOutput(changed: (String?) -> Unit) {
        val handler = Handler(Looper.getMainLooper())
        val tell = Runnable { changed(output()) }
        manager.registerAudioDeviceCallback(object : AudioDeviceCallback() {
            override fun onAudioDevicesAdded(added: Array<AudioDeviceInfo>) = later()
            override fun onAudioDevicesRemoved(removed: Array<AudioDeviceInfo>) = later()

            /** The system moves the music over a moment after the device appears. */
            private fun later() {
                handler.removeCallbacks(tell)
                handler.postDelayed(tell, 600)
            }
        }, handler)
    }

    private fun output(): String? {
        val device = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            manager.getAudioDevicesForAttributes(music).firstOrNull()
        } else {
            val all = manager.getDevices(AudioManager.GET_DEVICES_OUTPUTS)
            BEFORE_SPEAKER.firstNotNullOfOrNull { type -> all.find { it.type == type } }
        }
        val name = device?.productName?.toString()?.takeIf(String::isNotBlank) ?: return null
        // The phone's own jack has the name of the phone, like its speaker.
        val jack = device.type == AudioDeviceInfo.TYPE_WIRED_HEADPHONES || device.type == AudioDeviceInfo.TYPE_WIRED_HEADSET
        return if (jack) "$name (3.5 mm)" else name
    }

    private fun isDac(device: AudioDeviceInfo) = device.isSink &&
        (device.type == AudioDeviceInfo.TYPE_USB_DEVICE || device.type == AudioDeviceInfo.TYPE_USB_HEADSET)

    /** Device id, sample rate and encoding; or `[1]` without a DAC, `[2]` on an old system, `[3]` when it is not possible. */
    @JvmStatic
    fun claim(rate: Int): IntArray {
        val dac = manager.getDevices(AudioManager.GET_DEVICES_OUTPUTS).firstOrNull(::isDac) ?: return intArrayOf(1)
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE) return intArrayOf(2)
        return claim(dac, rate) ?: intArrayOf(3)
    }

    @RequiresApi(Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
    private fun claim(dac: AudioDeviceInfo, rate: Int): IntArray? {
        val offers = manager.getSupportedMixerAttributes(dac).filter {
            it.mixerBehavior == AudioMixerAttributes.MIXER_BEHAVIOR_BIT_PERFECT &&
                it.format.channelMask == AudioFormat.CHANNEL_OUT_STEREO &&
                it.format.encoding in ENCODINGS
        }
        val rates = offers.map { it.format.sampleRate }.distinct().sorted()
        // The song's own rate, else a multiple of it, else the next one up.
        val best = rates.find { it == rate } ?: rates.find { it > rate && it % rate == 0 } ?: rates.find { it > rate } ?: rates.lastOrNull()
        val offer = offers.filter { it.format.sampleRate == best }.minByOrNull { ENCODINGS.indexOf(it.format.encoding) }
        if (offer == null || !manager.setPreferredMixerAttributes(music, dac, offer)) {
            Log.w("mono", "no bit-perfect output on ${dac.productName}: ${offers.size} offers")
            return null
        }
        claimed = dac
        return intArrayOf(dac.id, offer.format.sampleRate, offer.format.encoding)
    }

    @JvmStatic
    fun release() {
        val dac = claimed ?: return
        claimed = null
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) manager.clearPreferredMixerAttributes(music, dac)
    }

    /** Where music goes first. */
    private val BEFORE_SPEAKER = listOf(
        AudioDeviceInfo.TYPE_BLUETOOTH_A2DP, AudioDeviceInfo.TYPE_USB_HEADSET, AudioDeviceInfo.TYPE_USB_DEVICE,
        AudioDeviceInfo.TYPE_WIRED_HEADPHONES, AudioDeviceInfo.TYPE_WIRED_HEADSET, AudioDeviceInfo.TYPE_BUILTIN_SPEAKER,
    )

    /** From best to worst: 24 bits also carry 16 unchanged. */
    private val ENCODINGS = listOf(
        AudioFormat.ENCODING_PCM_24BIT_PACKED, AudioFormat.ENCODING_PCM_32BIT, AudioFormat.ENCODING_PCM_FLOAT, AudioFormat.ENCODING_PCM_16BIT,
    )
}
