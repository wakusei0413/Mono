package com.mono.mobile.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.lerp
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import coil3.compose.AsyncImage
import com.mono.mobile.core.coverUrl
import kotlin.math.roundToInt

val MiniCover = 43.dp

/** The stage of the now-playing crystal is this much larger than the cover, as on the desktop. */
internal const val CRYSTAL_STAGE = 1.45f

/** Where the cover starts and lands, and the crystal it turns into. */
internal class CoverFlight {
    var from by mutableStateOf(Rect.Zero)

    /** At rest, relative to the now-playing page. */
    var to by mutableStateOf(Rect.Zero)
    val crystal = mutableStateOf<Frame?>(null)

    /** The now-playing page, which slides as a whole. */
    var page: LayoutCoordinates? = null

    fun place(cover: LayoutCoordinates) {
        page?.takeIf { it.isAttached }?.let { to = it.localBoundingBoxOf(cover, clipBounds = false) }
    }

    val ready get() = !from.isEmpty && !to.isEmpty
}

/**
 * The mini player's cover on its way to the now-playing page and back. As on
 * the desktop it only becomes the crystal near the end.
 */
@Composable
internal fun FlyingCover(flight: CoverFlight, url: String?, radius: Dp, progress: () -> Float) {
    if (!flight.ready) return
    val to = flight.to
    val density = LocalDensity.current
    val small = remember(url) { with(density) { url?.let { coverUrl(it, MiniCover.roundToPx().toUInt()) } } }
    val large = remember(url) { url?.let { coverUrl(it, 800u) } }
    fun mix(): Float {
        val t = ((progress() - 0.65f) / 0.35f).coerceIn(0f, 1f)
        return if (flight.crystal.value == null) 0f else t * t * (3 - 2 * t)
    }
    Box(
        Modifier.size(with(density) { to.width.toDp() }).graphicsLayer {
            val at = lerp(flight.from, to, progress().coerceIn(0f, 1f))
            val scale = at.width / to.width
            transformOrigin = TransformOrigin(0f, 0f)
            translationX = at.left
            translationY = at.top
            scaleX = scale
            scaleY = scale
            // Stays behind the crystal until that is nearly solid, so that nothing shines through.
            alpha = ((1f - mix()) / 0.3f).coerceAtMost(1f)
            shape = RoundedCornerShape(radius / scale)
            clip = true
        },
    ) {
        AsyncImage(small, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
        AsyncImage(large, null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
    }
    Canvas(Modifier.fillMaxSize()) {
        val alpha = mix()
        val image = flight.crystal.value?.image
        if (alpha <= 0f || image == null) return@Canvas
        val at = lerp(flight.from, to, progress().coerceIn(0f, 1f))
        val side = at.width * CRYSTAL_STAGE * OVERSCAN
        drawImage(
            image,
            dstOffset = IntOffset((at.center.x - side / 2).roundToInt(), (at.center.y - side / 2).roundToInt()),
            dstSize = IntSize(side.roundToInt(), side.roundToInt()),
            alpha = alpha,
            filterQuality = FilterQuality.Medium,
        )
    }
}
