package com.mono.mobile.ui

import android.graphics.Bitmap
import android.graphics.Canvas
import android.util.LruCache
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.foundation.layout.size
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.painter.BitmapPainter
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.Dp
import com.caverock.androidsvg.SVG
import com.caverock.androidsvg.SVGParseException

private val drawn = LruCache<Pair<String, Int>, ImageBitmap>(64)

/** An icon that JavaScript or a platform brings along as SVG, in the color of the text around it. */
@Composable
fun SvgIcon(svg: String, size: Dp, label: String? = null) {
    val px = with(LocalDensity.current) { size.roundToPx() }
    val image = remember(svg, px) { drawn[svg to px] ?: draw(svg, px)?.also { drawn.put(svg to px, it) } } ?: return
    Icon(BitmapPainter(image), label, Modifier.size(size))
}

private fun draw(source: String, px: Int): ImageBitmap? {
    val svg = try {
        SVG.getFromString(source)
    } catch (_: SVGParseException) {
        return null
    }
    svg.setDocumentWidth(px.toFloat())
    svg.setDocumentHeight(px.toFloat())
    val bitmap = Bitmap.createBitmap(px, px, Bitmap.Config.ARGB_8888)
    svg.renderToCanvas(Canvas(bitmap))
    return bitmap.asImageBitmap()
}
