package com.mono.mobile

import android.graphics.Bitmap

/** The 3D crystal cover drawn by the Rust core. Call [render], [cover] and [close] on one thread. */
class Crystal(front: Boolean, round: Boolean, heart: Boolean, accent: Int) {
    private var handle = create(front, round, heart, accent)

    fun cover(key: Long, bitmap: Bitmap) {
        if (handle != 0L) setCover(handle, key, bitmap)
    }

    /** The finger moved by [dx], [dy] dp within [seconds]. */
    fun drag(dx: Float, dy: Float, seconds: Float) = drag(handle, dx, dy, seconds)

    fun release() = release(handle)

    /**
     * Draws the next frame: [NO_GPU], [AT_REST] or [MOVING]. It faces the viewer while [upright];
     * [turn] is how much of its angle it shows on the way to or from the flat cover.
     */
    fun render(bitmap: Bitmap, playing: Boolean, upright: Boolean, turn: Float = 1f): Int =
        if (handle == 0L) NO_GPU else render(handle, bitmap, playing, upright, turn)

    fun close() {
        destroy(handle)
        handle = 0
    }

    companion object {
        const val NO_GPU = 0
        const val AT_REST = 1
        const val MOVING = 2

        @JvmStatic private external fun create(front: Boolean, round: Boolean, heart: Boolean, accent: Int): Long
        @JvmStatic private external fun destroy(handle: Long)
        @JvmStatic private external fun setCover(handle: Long, key: Long, bitmap: Bitmap)
        @JvmStatic private external fun drag(handle: Long, dx: Float, dy: Float, seconds: Float)
        @JvmStatic private external fun release(handle: Long)
        @JvmStatic private external fun render(handle: Long, bitmap: Bitmap, playing: Boolean, upright: Boolean, turn: Float): Int
    }
}
