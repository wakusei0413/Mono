package com.mono.mobile.rn

import android.content.Context
import android.view.GestureDetector
import android.view.MotionEvent
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ButtonGroupDefaults
import androidx.compose.material3.CircularWavyProgressIndicator
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.FilledIconToggleButton
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.LinearWavyProgressIndicator
import androidx.compose.material3.LoadingIndicator
import androidx.compose.material3.LocalMinimumInteractiveComponentSize
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.SliderState
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.ToggleButton
import androidx.compose.material3.ToggleButtonDefaults
import androidx.compose.material3.VerticalSlider
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.DpSize
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.mono.mobile.Mono
import com.mono.mobile.core.PlayState
import com.mono.mobile.ui.LocalTokens
import com.mono.mobile.ui.SvgIcon
import expo.modules.kotlin.AppContext
import expo.modules.kotlin.records.Field
import expo.modules.kotlin.records.Record
import expo.modules.kotlin.viewevent.EventDispatcher

/** One of Material's own components, as large as JavaScript makes the view. */
abstract class ControlView(context: Context, appContext: AppContext) : PartView(context, appContext) {
    override var dark by mutableStateOf(true)

    /** A finger on this never moves what is around it. */
    protected open val claims get() = false

    override fun dispatchTouchEvent(event: MotionEvent): Boolean {
        if (claims && event.actionMasked == MotionEvent.ACTION_DOWN) parent?.requestDisallowInterceptTouchEvent(true)
        return super.dispatchTouchEvent(event)
    }

    // When a swipe takes over, the gesture library tells each view here and nowhere else.
    // Compose has to hear of it too, or a button would stay pressed.
    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (event.actionMasked == MotionEvent.ACTION_CANCEL) getChildAt(0)?.dispatchTouchEvent(event)
        return super.onTouchEvent(event)
    }

    @Composable
    override fun Part() = CompositionLocalProvider(LocalMinimumInteractiveComponentSize provides 0.dp) { Control() }

    @Composable
    protected abstract fun Control()
}

/** Material's slider with Material's wavy progress as its track. It reads the player itself. */
class SeekBarView(context: Context, appContext: AppContext) : ControlView(context, appContext) {
    var label by mutableStateOf("")
    var motion by mutableStateOf(true)
    private val onDrag by EventDispatcher<Map<String, Double?>>()
    override val claims get() = true

    @Composable
    override fun Control() {
        val playback by Mono.player.playback.collectAsStateWithLifecycle()
        val state = remember { SliderState(0f) }
        var held by remember { mutableStateOf(false) }
        val playing = playback.player.state == PlayState.PLAYING
        LaunchedEffect(active) {
            if (!active && held) {
                held = false
                onDrag(mapOf("ms" to null))
            }
        }
        LaunchedEffect(active, playback, held) {
            if (!active || held) return@LaunchedEffect
            fun show(now: Long) {
                val part = if (playback.durationMs > 0) (playback.positionMs(now) / playback.durationMs).toFloat().coerceIn(0f, 1f) else 0f
                // A quarter of a pixel is not worth a layout.
                if (kotlin.math.abs(part - state.value) * width > 0.25f) state.value = part
            }
            show(System.nanoTime())
            while (playing) withFrameNanos(::show)
        }
        val source = remember { MutableInteractionSource() }
        val colors = SliderDefaults.colors(thumbColor = Color.White, activeTrackColor = Color.White, inactiveTrackColor = Color.White.copy(alpha = 0.22f))
        Slider(
            state = state,
            onValueChange = {
                held = true
                state.value = it
                onDrag(mapOf("ms" to it.toDouble() * playback.durationMs))
            },
            onValueChangeFinished = {
                if (held) Mono.player.seek((state.value.toDouble() * playback.durationMs).toLong())
                held = false
                onDrag(mapOf("ms" to null))
            },
            modifier = Modifier.fillMaxSize().semantics { contentDescription = label },
            colors = colors,
            interactionSource = source,
            thumb = { SliderDefaults.Thumb(source, isVertical = false, colors = colors, thumbSize = DpSize(4.dp, 22.dp)) },
            track = { Wave(it, active && playing && motion && !held) },
        )
    }

    @Composable
    private fun Wave(state: SliderState, wavy: Boolean) {
        val stroke = with(LocalDensity.current) { Stroke(4.dp.toPx(), cap = StrokeCap.Round) }
        // The wave ends in front of the thumb and the rest begins behind it.
        val before = with(LocalDensity.current) { 8.dp.toPx() }
        LinearWavyProgressIndicator(
            progress = { if (width > 0) (state.value - before / width).coerceAtLeast(0f) else 0f },
            modifier = Modifier.fillMaxWidth(),
            color = Color.White,
            trackColor = Color.White.copy(alpha = 0.22f),
            stroke = stroke,
            trackStroke = stroke,
            gapSize = 12.dp,
            stopSize = 0.dp,
            amplitude = { if (wavy) 1f else 0f },
            wavelength = 34.dp,
            waveSpeed = 24.dp,
        )
    }
}

/** Gains of ±12 dB: the bands of the equalizer side by side, or a single one lying down. */
class FadersView(context: Context, appContext: AppContext) : ControlView(context, appContext) {
    var values by mutableStateOf(emptyList<Double>())
    var labels by mutableStateOf(emptyList<String>())
    var vertical by mutableStateOf(false)
    private val onGain by EventDispatcher<Map<String, Any>>()
    override val claims get() = true

    /** Counts the double taps, so that every slider returns to where its value is. */
    private val zeroed = mutableStateOf<Pair<Int, Int>?>(null)
    private val taps = GestureDetector(context, object : GestureDetector.SimpleOnGestureListener() {
        override fun onDoubleTapEvent(e: MotionEvent): Boolean {
            if (e.actionMasked != MotionEvent.ACTION_UP || values.isEmpty()) return false
            val at = if (vertical) (e.x / width * values.size).toInt().coerceIn(values.indices) else 0
            // After the slider has taken the tap for a new place.
            post {
                zeroed.value = at to (zeroed.value?.second ?: 0) + 1
                onGain(mapOf("at" to at, "db" to 0.0))
            }
            return true
        }
    })

    override fun dispatchTouchEvent(event: MotionEvent): Boolean {
        taps.onTouchEvent(event)
        return super.dispatchTouchEvent(event)
    }

    @Composable
    override fun Control() {
        if (!vertical) Fader(0, Modifier.fillMaxSize())
        else Row { values.indices.forEach { Box(Modifier.weight(1f).fillMaxHeight(), Alignment.Center) { Fader(it, Modifier.fillMaxHeight()) } } }
    }

    @Composable
    private fun Fader(at: Int, modifier: Modifier) {
        val db = (values.getOrNull(at) ?: 0.0).toFloat()
        // Fingers move in half decibels; presets may lie between them.
        val state = remember { SliderState(db, 4 * MAX_DB - 1, -MAX_DB.toFloat()..MAX_DB.toFloat()).apply { shouldAutoSnap = false } }
        var held by remember { mutableStateOf(false) }
        LaunchedEffect(db) { if (!held) state.value = db }
        val zero = zeroed.value
        LaunchedEffect(zero) { if (zero?.first == at) state.value = 0f }
        val tokens = LocalTokens.current
        val colors = SliderDefaults.colors(inactiveTrackColor = if (vertical) tokens.surface else tokens.border)
        val source = remember { MutableInteractionSource() }
        val change = { value: Float ->
            held = true
            state.value = value
            onGain(mapOf("at" to at, "db" to value.toDouble()))
        }
        val named = modifier.semantics { contentDescription = labels.getOrElse(at) { "" } }
        val track = @Composable { slider: SliderState ->
            SliderDefaults.CenteredTrack(slider, colors = colors, drawStopIndicator = null, drawTick = { _, _ -> }, thumbTrackGapSize = 4.dp)
        }
        if (vertical) {
            VerticalSlider(
                state, change, named, onValueChangeFinished = { held = false }, topToBottom = false, colors = colors, interactionSource = source,
                thumb = { SliderDefaults.Thumb(source, isVertical = true, colors = colors, thumbSize = DpSize(28.dp, 4.dp)) }, track = track,
            )
        } else {
            Slider(
                state, change, named, onValueChangeFinished = { held = false }, colors = colors, interactionSource = source,
                thumb = { SliderDefaults.Thumb(source, isVertical = false, colors = colors, thumbSize = DpSize(4.dp, 36.dp)) }, track = track,
            )
        }
    }

    private companion object {
        const val MAX_DB = 12
    }
}

/** Shows only; the row around it is what one taps. */
class SwitchView(context: Context, appContext: AppContext) : ControlView(context, appContext) {
    var on by mutableStateOf(false)
    var icon by mutableStateOf<String?>(null)

    @Composable
    override fun Control() {
        val muted = LocalTokens.current.muted
        val check = icon
        Switch(
            checked = on,
            onCheckedChange = null,
            thumbContent = if (on && check != null) ({ SvgIcon(check, SwitchDefaults.IconSize) }) else null,
            colors = SwitchDefaults.colors(uncheckedThumbColor = muted, uncheckedBorderColor = muted),
        )
    }
}

class ChoiceRecord : Record {
    @Field val label: String = ""
    @Field val icon: String? = null
}

/** A connected button group, of which one is chosen. */
class ConnectedView(context: Context, appContext: AppContext) : ControlView(context, appContext) {
    var choices by mutableStateOf(emptyList<ChoiceRecord>())
    var selected by mutableIntStateOf(0)

    /** All share the width equally. */
    var fill by mutableStateOf(false)
    private val onChoose by EventDispatcher<Map<String, Int>>()

    @Composable
    override fun Control() {
        val tokens = LocalTokens.current
        val colors = ToggleButtonDefaults.colors(
            containerColor = tokens.surface,
            contentColor = tokens.foreground,
            checkedContainerColor = tokens.chosen,
            checkedContentColor = tokens.onChosen,
        )
        Row(horizontalArrangement = Arrangement.spacedBy(ButtonGroupDefaults.ConnectedSpaceBetween)) {
            choices.forEachIndexed { at, choice ->
                ToggleButton(
                    checked = at == selected,
                    onCheckedChange = { onChoose(mapOf("at" to at)) },
                    modifier = Modifier.fillMaxHeight().then(if (fill) Modifier.weight(1f) else Modifier).semantics { role = Role.RadioButton },
                    shapes = when {
                        choices.size == 1 -> ToggleButtonDefaults.shapesFor(ButtonDefaults.MinHeight)
                        at == 0 -> ButtonGroupDefaults.connectedLeadingButtonShapes()
                        at == choices.lastIndex -> ButtonGroupDefaults.connectedTrailingButtonShapes()
                        else -> ButtonGroupDefaults.connectedMiddleButtonShapes()
                    },
                    colors = colors,
                    contentPadding = PaddingValues(horizontal = if (fill) 6.dp else 14.dp),
                ) {
                    choice.icon?.let {
                        SvgIcon(it, 16.dp)
                        Spacer(Modifier.width(6.dp))
                    }
                    Text(choice.label, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
            }
        }
    }
}

class ActionRecord : Record {
    @Field val icon: String = ""
    @Field val label: String = ""
}

/** The buttons of a bar: each in a circle, neighbours joined as one group. */
class ActionsView(context: Context, appContext: AppContext) : ControlView(context, appContext) {
    var items by mutableStateOf(emptyList<ActionRecord>())
    var fill by mutableStateOf(Color.Transparent)
    var tint by mutableStateOf(Color.White)
    private val onTap by EventDispatcher<Map<String, Int>>()

    @Composable
    override fun Control() = Row(Modifier.fillMaxSize(), horizontalArrangement = Arrangement.spacedBy(2.dp)) {
        items.forEachIndexed { at, item ->
            val start = if (at == 0) 24.dp else 8.dp
            val end = if (at == items.lastIndex) 24.dp else 8.dp
            FilledIconButton(
                onClick = { onTap(mapOf("at" to at)) },
                shapes = IconButtonDefaults.shapes(RoundedCornerShape(start, end, end, start), RoundedCornerShape(12.dp)),
                modifier = Modifier.weight(1f).fillMaxHeight(),
                colors = IconButtonDefaults.filledIconButtonColors(containerColor = fill, contentColor = tint),
            ) { SvgIcon(item.icon, 22.dp, item.label) }
        }
    }
}

enum class ButtonKind { Filled, Tonal, Text }

class ButtonView(context: Context, appContext: AppContext) : ControlView(context, appContext) {
    var kind by mutableStateOf(ButtonKind.Text)
    var text by mutableStateOf("")
    var icon by mutableStateOf<String?>(null)
    var enabledNow by mutableStateOf(true)
    var color by mutableStateOf(Color.Unspecified)
    var fill by mutableStateOf(Color.Unspecified)
    private val onTap by EventDispatcher<Unit>()

    @Composable
    override fun Control() {
        val shapes = ButtonDefaults.shapes()
        val click = { onTap(Unit) }
        val content: @Composable (RowScope.() -> Unit) = {
            icon?.let {
                SvgIcon(it, ButtonDefaults.IconSize)
                Spacer(Modifier.width(ButtonDefaults.IconSpacing))
            }
            Text(text, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        val padding = PaddingValues(horizontal = if (kind == ButtonKind.Text) 12.dp else 16.dp)
        when (kind) {
            ButtonKind.Filled -> Button(click, shapes, Modifier.fillMaxSize(), enabledNow, ButtonDefaults.buttonColors(fill, color), contentPadding = padding, content = content)
            ButtonKind.Tonal -> FilledTonalButton(click, shapes, Modifier.fillMaxSize(), enabledNow, ButtonDefaults.filledTonalButtonColors(fill, color), contentPadding = padding, content = content)
            ButtonKind.Text -> TextButton(click, shapes, Modifier.fillMaxSize(), enabledNow, ButtonDefaults.textButtonColors(contentColor = color), contentPadding = padding, content = content)
        }
    }
}

/** Round while paused, a soft square while playing. It reads the player itself, so it answers at once. */
class PlayButtonView(context: Context, appContext: AppContext) : ControlView(context, appContext) {
    var play by mutableStateOf("")
    var pause by mutableStateOf("")
    var label by mutableStateOf("")
    var iconSize by mutableStateOf(24.0)
    var color by mutableStateOf(Color.White)
    var fill by mutableStateOf(Color.Transparent)

    @Composable
    override fun Control() {
        val playback by Mono.player.playback.collectAsStateWithLifecycle()
        Box(Modifier.fillMaxSize(), Alignment.Center) {
            FilledIconToggleButton(
                checked = playback.active,
                onCheckedChange = { Mono.player.togglePlay() },
                modifier = Modifier.fillMaxSize().semantics { role = Role.Button },
                shapes = IconButtonDefaults.toggleableShapes(
                    shape = RoundedCornerShape(50),
                    pressedShape = RoundedCornerShape(22),
                    checkedShape = RoundedCornerShape(34),
                ),
                colors = IconButtonDefaults.filledIconToggleButtonColors(
                    containerColor = fill, contentColor = color, checkedContainerColor = fill, checkedContentColor = color,
                ),
            ) { SvgIcon(if (playback.active) pause else play, iconSize.dp, label) }
            if (playback.player.state == PlayState.LOADING) {
                CircularWavyProgressIndicator(Modifier.fillMaxSize().padding(3.dp), color = LocalTokens.current.accent, trackColor = Color.Transparent)
            }
        }
    }
}

/** The shape that keeps changing while something loads. */
class SpinnerView(context: Context, appContext: AppContext) : ControlView(context, appContext) {
    @Composable
    override fun Control() = LoadingIndicator(Modifier.fillMaxSize(), LocalTokens.current.accent)
}
