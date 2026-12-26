package com.mono.mobile

import android.graphics.Bitmap

/** The desktop's flowing color backdrop, drawn by the Rust core. */
object Backdrop {
    /** The colors of a cover, to pass to [render] or to blend with others. */
    @JvmStatic external fun palette(cover: Bitmap): FloatArray

    @JvmStatic external fun render(bitmap: Bitmap, palette: FloatArray, seconds: Float): Boolean
}
