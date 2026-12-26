package com.mono.mobile.rn

import android.animation.ValueAnimator
import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RectF
import android.view.View
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.platform.ViewCompositionStrategy
import androidx.compose.ui.unit.min
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.mono.mobile.Mono
import com.mono.mobile.ui.CrystalCover
import com.mono.mobile.ui.FlowingBackdrop
import com.mono.mobile.ui.Frame
import com.mono.mobile.ui.LyricsPane
import com.mono.mobile.ui.MonoTheme
import com.mono.mobile.ui.OVERSCAN
import com.mono.mobile.ui.Posters
import expo.modules.kotlin.AppContext
import expo.modules.kotlin.viewevent.EventDispatcher
import expo.modules.kotlin.views.ExpoView
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.ExperimentalCoroutinesApi

/** By then a page has slid in. */
private const val PAGE_SETTLES = 320L

/** A part drawn in Compose as a view that React Native places and moves. */
abstract class PartView(context: Context, appContext: AppContext) : ExpoView(context, appContext) {
    /** Animations stop while the view is out of sight. */
    var active by mutableStateOf(false)

    /** The now-playing page is dark by day too. */
    open val dark: Boolean get() = true

    // React Native only lays out its own views, not what Compose adds.
    override val shouldUseAndroidLayout = true

    private var content: ComposeView? = null

    /** Milliseconds until Compose starts, which is costly; null for never. */
    protected open val composeAfter: Long? get() = 0

    private val compose = Runnable {
        if (content != null) return@Runnable
        val view = ComposeView(context).apply {
            setViewCompositionStrategy(ViewCompositionStrategy.DisposeOnDetachedFromWindowOrReleasedFromPool)
            setContent { MonoTheme(dark) { Part() } }
        }
        content = view
        addView(view, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
        requestLayout()
    }

    @Composable
    protected abstract fun Part()

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        // Compose cannot measure without a window.
        if (isAttachedToWindow) super.onMeasure(widthMeasureSpec, heightMeasureSpec)
        else setMeasuredDimension(MeasureSpec.getSize(widthMeasureSpec), MeasureSpec.getSize(heightMeasureSpec))
    }

    override fun onLayout(changed: Boolean, left: Int, top: Int, right: Int, bottom: Int) {
        if (!isAttachedToWindow) return
        val content = content ?: return
        content.measure(
            MeasureSpec.makeMeasureSpec(right - left, MeasureSpec.EXACTLY),
            MeasureSpec.makeMeasureSpec(bottom - top, MeasureSpec.EXACTLY),
        )
        content.layout(0, 0, right - left, bottom - top)
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        composeAfter?.let { if (it == 0L) compose.run() else postDelayed(compose, it) }
        post { requestLayout() }
    }

    override fun onDetachedFromWindow() {
        removeCallbacks(compose)
        super.onDetachedFromWindow()
    }
}

/** A picture drawn without Compose. It is there with the first frame if it was made in time, and fades in otherwise. */
private class Poster(private val view: View) {
    private val paint = Paint(Paint.FILTER_BITMAP_FLAG)
    private var bitmap: Bitmap? = null
    private var wanted: Deferred<Bitmap?>? = null
    private var fade: ValueAnimator? = null

    fun show(next: Deferred<Bitmap?>?) {
        if (next === wanted) return
        wanted = next
        if (next == null) return clear()
        if (next.isCompleted) return set(next, 255)
        next.invokeOnCompletion { view.post { if (next === wanted) set(next, if (bitmap == null) 0 else 255) } }
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    private fun set(done: Deferred<Bitmap?>, alpha: Int) {
        bitmap = if (done.isCancelled) null else done.getCompleted()
        paint.alpha = alpha
        fade?.cancel()
        if (alpha < 255) {
            fade = ValueAnimator.ofInt(alpha, 255).apply {
                duration = 200
                addUpdateListener {
                    paint.alpha = it.animatedValue as Int
                    view.invalidate()
                }
                start()
            }
        }
        view.invalidate()
    }

    fun cancel() {
        fade?.cancel()
        fade = null
        wanted = null
    }

    fun clear() {
        cancel()
        bitmap = null
        view.invalidate()
    }

    fun draw(canvas: Canvas, into: RectF) {
        bitmap?.let { canvas.drawBitmap(it, null, into, paint) }
    }
}

/**
 * The now-playing crystal, for which the view has to be [OVERSCAN] times the stage,
 * or the one above the songs of a [page].
 */
class CrystalView(context: Context, appContext: AppContext) : PartView(context, appContext) {
    var url by mutableStateOf<String?>(null)
    var playing by mutableStateOf(false)
    var page by mutableStateOf(false)
    var round by mutableStateOf(false)
    var heart by mutableStateOf(false)

    /** Faces the viewer: it loads, or motion is off. */
    var upright by mutableStateOf(false)

    /** How much of its angle it shows, on the way to or from the flat cover. */
    var turn by mutableFloatStateOf(1f)
    private val onReady by EventDispatcher<Unit>()

    private val poster = Poster(this)

    /** The moving crystal has taken over from the poster. */
    private var live = false

    // The page slides in with the poster alone.
    override val composeAfter get() = if (page) PAGE_SETTLES else 0L

    fun update() {
        if (!page || live || width == 0) return
        poster.show(Posters.crystal(context, url, round, heart, minOf(width, height)))
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w, h, oldw, oldh)
        update()
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        update()
    }

    override fun onDetachedFromWindow() {
        poster.cancel()
        live = false
        super.onDetachedFromWindow()
    }

    override fun dispatchDraw(canvas: Canvas) {
        val side = minOf(width, height).toFloat()
        val left = (width - side) / 2
        val top = (height - side) / 2
        if (page && !live) poster.draw(canvas, RectF(left, top, left + side, top + side))
        super.dispatchDraw(canvas)
    }

    @Composable
    override fun Part() {
        val frame = remember { mutableStateOf<Frame?>(null) }
        val ready = frame.value != null
        LaunchedEffect(ready) {
            if (!ready) return@LaunchedEffect
            live = true
            invalidate()
            onReady(Unit)
        }
        BoxWithConstraints(Modifier.fillMaxSize(), Alignment.Center) {
            val side = min(maxWidth, maxHeight)
            CrystalCover(url, if (page) side else side / OVERSCAN, front = !page, round = round, heart = heart, playing = playing, visible = active, upright = upright, turn = { turn }, shown = frame)
        }
    }
}

class BackdropView(context: Context, appContext: AppContext) : PartView(context, appContext) {
    var url by mutableStateOf<String?>(null)

    /** Never moves, so it is a picture. */
    var still = false
    private val poster = Poster(this)
    override val composeAfter get() = if (still) null else 0L

    fun update() {
        if (still) poster.show(url?.let { Posters.backdrop(context, it) })
    }

    override fun onDetachedFromWindow() {
        poster.cancel()
        super.onDetachedFromWindow()
    }

    override fun dispatchDraw(canvas: Canvas) {
        if (still) poster.draw(canvas, RectF(0f, 0f, width.toFloat(), height.toFloat()))
        super.dispatchDraw(canvas)
    }

    @Composable
    override fun Part() = FlowingBackdrop(url, Modifier.fillMaxSize(), moving = active)
}

class LyricsView(context: Context, appContext: AppContext) : PartView(context, appContext) {
    @Composable
    override fun Part() {
        val playback by Mono.player.playback.collectAsStateWithLifecycle()
        LyricsPane(Mono.player, playback, visible = active)
    }
}
