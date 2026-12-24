package com.mono.mobile.ui

import android.graphics.Bitmap
import android.os.SystemClock
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.IntSize
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.currentStateAsState
import com.mono.mobile.Backdrop
import kotlin.math.roundToInt
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext

private const val WIDTH_PX = 120
private const val FRAME_MS = 50L
private const val FADE_MS = 550f

/** Clouds in the colors of a cover, as behind the desktop's player. They drift while [moving]. */
@Composable
fun FlowingBackdrop(url: String?, modifier: Modifier = Modifier, moving: Boolean = true) {
    val context = LocalContext.current
    val fade = remember { PaletteFade() }
    var target by remember { mutableStateOf<FloatArray?>(null) }
    LaunchedEffect(url) {
        val cover = url?.let { loadPixels(context, it, 160u) } ?: return@LaunchedEffect
        target = withContext(renderThread) { Backdrop.palette(cover) }
    }
    BoxWithConstraints(modifier) {
        val height = (WIDTH_PX * (maxHeight / maxWidth)).roundToInt().coerceIn(32, 320)
        val buffers = remember(height) { List(2) { Bitmap.createBitmap(WIDTH_PX, height, Bitmap.Config.ARGB_8888) } }
        var frame by remember { mutableStateOf<Frame?>(null) }
        val lifecycle by LocalLifecycleOwner.current.lifecycle.currentStateAsState()
        val visible = lifecycle.isAtLeast(Lifecycle.State.STARTED)
        LaunchedEffect(target, buffers, moving, visible) {
            fade.to(target ?: return@LaunchedEffect)
            while (visible) {
                val next = buffers.firstOrNull { it !== frame?.bitmap } ?: buffers[0]
                val palette = fade.now()
                if (withContext(renderThread) { Backdrop.render(next, palette, fade.seconds()) }) frame = Frame(next)
                if (!moving && fade.done()) break
                delay(FRAME_MS)
            }
        }
        Canvas(Modifier.fillMaxSize()) {
            val shown = frame ?: return@Canvas
            drawImage(
                shown.image,
                dstSize = IntSize(size.width.roundToInt(), size.height.roundToInt()),
                filterQuality = FilterQuality.Medium,
            )
        }
    }
}

/** Blends from one cover's colors to the next. */
private class PaletteFade {
    private val born = SystemClock.elapsedRealtime()
    private var from: FloatArray? = null
    private var to = FloatArray(0)
    private var started = 0L

    fun to(palette: FloatArray) {
        if (palette === to) return
        from = if (to.isEmpty()) null else now()
        to = palette
        started = SystemClock.elapsedRealtime()
    }

    fun seconds() = (SystemClock.elapsedRealtime() - born) / 1000f

    fun done() = from == null || SystemClock.elapsedRealtime() - started >= FADE_MS

    fun now(): FloatArray {
        val from = from ?: return to
        val t = ((SystemClock.elapsedRealtime() - started) / FADE_MS).coerceIn(0f, 1f)
        val eased = t * t * (3 - 2 * t)
        return FloatArray(to.size) { from[it] + (to[it] - from[it]) * eased }
    }
}
