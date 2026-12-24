package com.mono.mobile.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.MotionDurationScale
import androidx.compose.ui.layout.Layout
import kotlin.math.abs
import kotlin.math.exp
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch

/** How fast the spring answers, in radians per second. A little calmer than on the desktop, as it covers the whole screen. */
private const val RESPONSE = 19f

/** A late frame delays the motion instead of making it jump. */
private const val MAX_STEP = 0.02f

/** Under a pixel of a tall screen, so that the landing is never cut short. */
private const val REST = 0.0002f

/**
 * How far the now-playing page is open, from 0 (mini player) to 1. The
 * desktop's critically damped spring: it starts at once, lands softly, and
 * keeps its speed when it is turned around half-way.
 */
@Stable
internal class Reveal(private val scope: CoroutineScope) {
    var value by mutableFloatStateOf(0f)
        private set
    var target by mutableFloatStateOf(0f)
        private set
    private var velocity = 0f
    private var motion: Job? = null

    fun drag(by: Float) {
        motion?.cancel()
        velocity = 0f
        value = (value + by).coerceIn(0f, 1f)
    }

    /** [speed] is that of the finger that let go. */
    fun settle(to: Float, speed: Float? = null) {
        speed?.let { velocity = it }
        target = to
        motion?.cancel()
        motion = scope.launch {
            val slowdown = coroutineContext[MotionDurationScale]?.scaleFactor ?: 1f
            var last = 0L
            while (slowdown > 0f) {
                val now = withFrameNanos { it }
                val dt = if (last == 0L) 1 / 120f else ((now - last) / 1e9f / slowdown).coerceIn(0f, MAX_STEP)
                last = now
                val away = value - to
                val pull = velocity + RESPONSE * away
                val decay = exp(-RESPONSE * dt)
                val next = (away + pull * dt) * decay
                velocity = (velocity - RESPONSE * pull * dt) * decay
                // A hard flick would shoot past the end.
                if (next * away < 0f || (abs(next) < REST && abs(velocity) < REST * RESPONSE * 2)) break
                value = (to + next).coerceIn(0f, 1f)
            }
            velocity = 0f
            value = to
        }
    }
}

/** Keeps [content] composed and measured, but neither drawn nor touchable, until [shown]. */
@Composable
internal fun Prepared(shown: () -> Boolean, modifier: Modifier = Modifier, content: @Composable () -> Unit) =
    Layout(content, modifier) { measurables, constraints ->
        val pages = measurables.map { it.measure(constraints) }
        layout(constraints.maxWidth, constraints.maxHeight) {
            if (shown()) pages.forEach { it.place(0, 0) }
        }
    }
