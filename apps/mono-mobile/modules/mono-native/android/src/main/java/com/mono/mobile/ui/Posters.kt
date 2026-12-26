package com.mono.mobile.ui

import android.content.Context
import android.graphics.Bitmap
import android.util.LruCache
import androidx.compose.ui.graphics.toArgb
import com.mono.mobile.Backdrop
import com.mono.mobile.Crystal
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.withContext

/** Covers of pages in pixels, for the crystal above their songs. */
internal const val PAGE_COVER = 512u
private const val BACKDROP_PX = 120

/**
 * The first picture of a page's crystal and backdrop. It is made as soon as a
 * finger is on the way to the page, so that the page never opens without them.
 * Only for the main thread, which does none of the work.
 */
@OptIn(ExperimentalCoroutinesApi::class)
internal object Posters {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val pictures = LruCache<String, Deferred<Bitmap?>>(16)

    private var heart = 0

    /** The color of the heart that stands for liked songs. */
    fun accent(context: Context): Int {
        if (heart == 0) heart = Tokens.load(context.assets, true).heart.toArgb()
        return heart
    }

    /** The crystal as it looks before it turns, [px] wide; null without a GPU or cover. */
    fun crystal(context: Context, url: String?, round: Boolean, heart: Boolean, px: Int): Deferred<Bitmap?> =
        picture("crystal $round $heart $px ${url.takeUnless { heart }}") {
            val cover = if (url == null || heart) null else loadPixels(context, url, PAGE_COVER) ?: return@picture null
            withContext(renderThread) {
                val crystal = Crystal(front = false, round, heart, accent(context))
                try {
                    if (cover != null) crystal.cover(url.hashCode().toLong(), cover)
                    val bitmap = Bitmap.createBitmap(px, px, Bitmap.Config.ARGB_8888)
                    bitmap.takeIf { crystal.render(it, playing = false, upright = true) != Crystal.NO_GPU }
                } finally {
                    crystal.close()
                }
            }
        }

    fun backdrop(context: Context, url: String): Deferred<Bitmap?> = picture("backdrop $url") {
        val cover = loadPixels(context, url, PAGE_COVER) ?: return@picture null
        withContext(renderThread) {
            val small = Bitmap.createScaledBitmap(cover, 160, 160, true)
            val bitmap = Bitmap.createBitmap(BACKDROP_PX, BACKDROP_PX, Bitmap.Config.ARGB_8888)
            bitmap.takeIf { Backdrop.render(it, Backdrop.palette(small), 0f) }
        }
    }

    private fun picture(key: String, make: suspend () -> Bitmap?): Deferred<Bitmap?> {
        // What failed is tried again the next time.
        pictures.get(key)?.takeUnless { it.isCompleted && (it.isCancelled || it.getCompleted() == null) }?.let { return it }
        return scope.async { runCatching { make() }.getOrNull() }.also { pictures.put(key, it) }
    }
}
