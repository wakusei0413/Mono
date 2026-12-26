package com.mono.mobile

/** Moves the lyrics with the desktop's lyrics engine. Everything is in dp. */
class LyricsStage {
    private val handle = create()

    /** The finger moved the lines down by [dy]. */
    fun scroll(dy: Float) = scroll(handle, dy)

    /** [line] is under the finger, -1 for none. */
    fun press(line: Int) = press(handle, line)

    fun seek(line: Int) = seek(handle, line)

    /** Fills [out] for this moment: [STALE], [AT_REST] or [MOVING]. With [still] nothing glides. */
    fun frame(positionSec: Double, dt: Float, viewport: Float, heights: FloatArray, out: FloatArray, still: Boolean): Int =
        frame(handle, positionSec, dt, viewport, heights, out, still)

    fun close() = destroy(handle)

    companion object {
        /** The core already has other lyrics than the ones measured. */
        const val STALE = -1
        const val AT_REST = 0
        const val MOVING = 1

        // Layout of a frame, see `crates/mono-ffi/src/lyrics.rs`.
        const val HEAD = 4
        const val STRIDE = 10
        const val MODE = 0
        const val Y = 1
        const val SCALE = 2
        const val BLUR = 3
        const val SUNG = 4
        const val UPCOMING = 5
        const val DETAIL = 6
        const val BACKGROUND_SUNG = 7
        const val BACKGROUND_UPCOMING = 8
        const val CLICKABLE = 9

        @JvmStatic private external fun create(): Long
        @JvmStatic private external fun destroy(handle: Long)
        @JvmStatic private external fun scroll(handle: Long, dy: Float)
        @JvmStatic private external fun press(handle: Long, line: Int)
        @JvmStatic private external fun seek(handle: Long, line: Int)
        @JvmStatic private external fun frame(
            handle: Long, positionSec: Double, dt: Float, viewport: Float, heights: FloatArray, out: FloatArray, still: Boolean,
        ): Int
    }
}
