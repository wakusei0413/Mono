package com.mono.mobile.ui

import android.content.Context
import android.graphics.Bitmap
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.PointerInputChange
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.currentStateAsState
import coil3.SingletonImageLoader
import coil3.request.ImageRequest
import coil3.request.allowHardware
import coil3.toBitmap
import com.mono.mobile.Crystal
import com.mono.mobile.core.coverUrl
import java.util.concurrent.Executors
import kotlin.math.roundToInt
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withContext

/** The GPU engine is shared, so every crystal and backdrop is drawn on this thread. */
internal val renderThread = Executors.newSingleThreadExecutor { Thread(it, "crystal") }.asCoroutineDispatcher()

/** The core draws the now-playing crystal into a frame this much larger than its stage. */
internal const val OVERSCAN = 1.15f
private const val MAX_FRAME_PX = 1120

/**
 * The cover as a block of crystal. Drag sideways to spin it; with [front] it
 * turns and floats to the music, and is spun after a long press. Falls back to the flat cover without a GPU.
 * It faces the viewer while [upright] and while a cover loads; [turn] unwinds it as it flies.
 * [shown] receives every frame.
 */
@Composable
internal fun CrystalCover(
    url: String?,
    size: Dp,
    modifier: Modifier = Modifier,
    front: Boolean = false,
    round: Boolean = false,
    heart: Boolean = false,
    playing: Boolean = false,
    visible: Boolean = true,
    upright: Boolean = false,
    turn: () -> Float = { 1f },
    shown: MutableState<Frame?> = remember { mutableStateOf(null) },
) {
    val tokens = LocalTokens.current
    var noGpu by remember { mutableStateOf(false) }
    if (noGpu) {
        Cover(url, size * 0.8f, if (round) size / 2 else tokens.coverRadius, modifier)
        return
    }
    val context = LocalContext.current
    val density = LocalDensity.current
    val haptics = LocalHapticFeedback.current
    val scale = if (front) OVERSCAN else 1f
    val px = with(density) { (size * scale).toPx() }.roundToInt().coerceAtMost(MAX_FRAME_PX)
    val crystal = remember(front, round, heart) { Crystal(front, round, heart, tokens.heart.toArgb()) }
    DisposableEffect(crystal) {
        onDispose { renderThread.executor.execute { crystal.close() } }
    }
    // Restarts the loop after it came to rest.
    var wake by remember { mutableIntStateOf(0) }
    // Also what failed to load.
    var loaded by remember(crystal) { mutableStateOf<String?>(null) }
    val loading = url != null && !heart && loaded != url
    LaunchedEffect(crystal, url) {
        if (url == null || heart) return@LaunchedEffect
        val pixels = loadPixels(context, url, if (front) 800u else PAGE_COVER)
        if (pixels != null) withContext(renderThread) { crystal.cover(url.hashCode().toLong(), pixels) }
        loaded = url
        wake++
    }
    var frame by shown
    val buffers = remember(px) { List(2) { Bitmap.createBitmap(px, px, Bitmap.Config.ARGB_8888) } }
    // In flight it has to keep up with the finger more than it has to be sharp: a quarter of the pixels.
    val flying = remember(px) { List(2) { Bitmap.createBitmap(px / 2, px / 2, Bitmap.Config.ARGB_8888) } }
    val lifecycle by LocalLifecycleOwner.current.lifecycle.currentStateAsState()
    val running = visible && lifecycle.isAtLeast(Lifecycle.State.STARTED)
    val still = upright || loading
    LaunchedEffect(crystal, buffers, playing, running, wake, still) {
        // Never an empty block in place of the flat cover.
        if (loading && frame == null) return@LaunchedEffect
        // One frame ahead of time, so that it is there when the page opens.
        while (running || frame == null) {
            val at = turn()
            val next = (if (at < 1f) flying else buffers).first { it !== frame?.bitmap }
            when (withContext(renderThread) { crystal.render(next, playing, still, at) }) {
                Crystal.NO_GPU -> {
                    noGpu = true
                    return@LaunchedEffect
                }
                Crystal.AT_REST -> {
                    frame = Frame(next)
                    // Until the finger moves it on.
                    snapshotFlow(turn).first { it != at }
                    continue
                }
            }
            frame = Frame(next)
            withFrameNanos { }
        }
    }
    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .size(size)
            .pointerInput(crystal, front) {
                var last = 0L
                val start = { _: Offset ->
                    last = 0
                    wake++
                    if (front) haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                }
                val turn = { change: PointerInputChange, dx: Float ->
                    val seconds = if (last == 0L) 0.016f else (change.uptimeMillis - last) / 1000f
                    last = change.uptimeMillis
                    val dy = change.position.y - change.previousPosition.y
                    crystal.drag(dx.toDp().value, dy.toDp().value, seconds)
                    change.consume()
                }
                // On the now-playing page a plain swipe turns the page.
                if (front) detectDragGesturesAfterLongPress(start, crystal::release, crystal::release) { change, by -> turn(change, by.x) }
                else detectHorizontalDragGestures(start, crystal::release, crystal::release, turn)
            },
    ) {
        Canvas(Modifier.size(size)) {
            val image = frame?.image ?: return@Canvas
            val side = (this.size.width * scale).roundToInt()
            val inset = ((this.size.width - side) / 2).roundToInt()
            drawImage(
                image,
                dstOffset = IntOffset(inset, inset),
                dstSize = IntSize(side, side),
                filterQuality = FilterQuality.Medium,
            )
        }
    }
}

/** A new instance per drawn frame, so that Compose redraws a reused bitmap. */
internal class Frame(val bitmap: Bitmap) {
    val image: ImageBitmap = bitmap.asImageBitmap()
}

/** A cover in memory the core can read. */
internal suspend fun loadPixels(context: Context, url: String, size: UInt): Bitmap? {
    val request = ImageRequest.Builder(context).data(coverUrl(url, size)).allowHardware(false).build()
    val bitmap = SingletonImageLoader.get(context).execute(request).image?.toBitmap() ?: return null
    return if (bitmap.config == Bitmap.Config.ARGB_8888) bitmap else bitmap.copy(Bitmap.Config.ARGB_8888, false)
}
