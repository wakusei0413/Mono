package com.mono.mobile.ui

import android.graphics.RenderEffect
import android.graphics.RuntimeShader
import android.os.Build
import androidx.annotation.RequiresApi
import androidx.compose.animation.core.AnimationState
import androidx.compose.animation.core.animateDecay
import androidx.compose.animation.splineBasedDecay
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.awaitVerticalTouchSlopOrCancellation
import androidx.compose.foundation.gestures.verticalDrag
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.BlurEffect
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.ClipOp
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.GraphicsContext
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.TileMode
import androidx.compose.ui.graphics.asComposeRenderEffect
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.layer.CompositingStrategy
import androidx.compose.ui.graphics.layer.GraphicsLayer
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.input.pointer.util.addPointerInputChange
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalGraphicsContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.drawText
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.mono.mobile.LyricsStage
import com.mono.mobile.MonoPlayer
import com.mono.mobile.Playback
import com.mono.mobile.R
import com.mono.mobile.core.LoadStatus
import com.mono.mobile.core.LyricLineItem
import com.mono.mobile.core.LyricWordItem
import com.mono.mobile.core.PlayState
import kotlin.math.abs
import kotlin.math.min
import kotlin.math.roundToInt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** Main text size in dp; the other sizes follow it as on the desktop (`lyrics_stage.rs`). */
private const val BASE = 31f

/** Lyrics that follow the song word by word. Tap a line to jump to it. */
@Composable
fun LyricsPane(mono: MonoPlayer, playback: Playback, modifier: Modifier = Modifier, visible: Boolean = true) {
    val lyrics by mono.lyrics.collectAsStateWithLifecycle()
    val settings by mono.settings.collectAsStateWithLifecycle()
    when {
        lyrics.status == LoadStatus.Loading -> Box(modifier.fillMaxSize(), Alignment.Center) { Spinner(28.dp) }
        lyrics.lines.isEmpty() -> Box(modifier.fillMaxSize(), Alignment.Center) {
            Text(stringResource(R.string.no_lyrics), color = Color.White.copy(alpha = 0.6f), fontSize = 16.sp)
        }
        else -> Stage(
            mono, playback, lyrics.lines, lyrics.offsetMs,
            translation = settings?.showTranslation != false, romaji = settings?.showRomaji == true, still = settings?.motion == false, visible, modifier,
        )
    }
}

@Composable
private fun Stage(
    mono: MonoPlayer,
    playback: Playback,
    lines: List<LyricLineItem>,
    offsetMs: Long,
    translation: Boolean,
    romaji: Boolean,
    still: Boolean,
    visible: Boolean,
    modifier: Modifier,
) {
    val stage = remember { LyricsStage() }
    DisposableEffect(stage) { onDispose { stage.close() } }
    val graphics = LocalGraphicsContext.current
    val painter = remember(graphics) { LinePainter(graphics) }
    DisposableEffect(painter) { onDispose { painter.release() } }
    val measurer = rememberTextMeasurer(cacheSize = 0)
    val density = LocalDensity.current
    val scope = rememberCoroutineScope()
    BoxWithConstraints(modifier.fillMaxSize().clipToBounds()) {
        val width = constraints.maxWidth
        val viewport = maxHeight.value
        val sheet by produceState<LyricSheet?>(null, lines, width, translation, romaji) {
            value = withContext(Dispatchers.Default) { LyricSheet(measurer, density, lines, width, translation, romaji) }
        }
        val shown = sheet ?: return@BoxWithConstraints
        var tick by remember { mutableIntStateOf(0) }
        // Continues the loop after everything came to rest. The loop itself is never
        // restarted: a restart costs a frame, and a finger would cause one every frame.
        val wake = remember { Channel<Unit>(Channel.CONFLATED) }
        val song by rememberUpdatedState(playback)
        val offset by rememberUpdatedState(offsetMs)
        val height by rememberUpdatedState(viewport)
        val calm by rememberUpdatedState(still)
        LaunchedEffect(shown) { painter.clear() }
        LaunchedEffect(playback, offsetMs, viewport) { wake.trySend(Unit) }
        LaunchedEffect(shown, visible) {
            val voice = Voice()
            var last = 0L
            var resting = false
            while (visible) {
                val state = withFrameNanos { now ->
                    val dt = if (last == 0L) 1 / 120f else ((now - last) / 1e9f).coerceIn(0f, 0.05f)
                    last = now
                    stage.frame((voice.positionMs(song, now) + offset) / 1000.0, dt, height, shown.heights, shown.frame, calm)
                }
                shown.ready = state != LyricsStage.STALE
                val rests = state != LyricsStage.MOVING
                if (!rests || !resting) tick++
                resting = rests
                if (rests && song.player.state != PlayState.PLAYING) {
                    wake.receive()
                    last = 0L
                    resting = false
                }
            }
        }
        val seek by rememberUpdatedState { line: Int ->
            stage.seek(line)
            mono.seek(lines[line].startMs.toLong() - offsetMs)
            if (!playback.active) mono.play()
        }
        Canvas(
            Modifier.fillMaxSize().pointerInput(shown) {
                var fling: Job? = null
                fun scroll(px: Float) {
                    stage.scroll(px.toDp().value)
                    wake.trySend(Unit)
                }
                awaitEachGesture {
                    val down = awaitFirstDown()
                    fling?.cancel()
                    val line = shown.lineAt(down.position.y.toDp().value)
                    stage.press(line)
                    wake.trySend(Unit)
                    val velocity = VelocityTracker()
                    velocity.addPointerInputChange(down)
                    val drag = awaitVerticalTouchSlopOrCancellation(down.id) { change, over ->
                        change.consume()
                        scroll(over)
                    }
                    stage.press(-1)
                    if (drag == null) {
                        // Not a sideways swipe that had no page to go to.
                        val lifted = currentEvent.changes.all {
                            !it.pressed && !it.isConsumed && (it.position - down.position).getDistance() < viewConfiguration.touchSlop
                        }
                        if (lifted && line >= 0) seek(line)
                        wake.trySend(Unit)
                        return@awaitEachGesture
                    }
                    val lifted = verticalDrag(drag.id) {
                        velocity.addPointerInputChange(it)
                        scroll(it.positionChange().y)
                        it.consume()
                    }
                    if (lifted) {
                        fling = scope.launch {
                            var before = 0f
                            AnimationState(0f, velocity.calculateVelocity().y).animateDecay(splineBasedDecay(this@pointerInput)) {
                                scroll(value - before)
                                before = value
                            }
                        }
                    }
                }
            },
        ) {
            tick
            if (shown.ready) with(painter) { paint(shown) }
        }
    }
}

/** The playhead without its small corrections: they are made up for little by little, as a jump would show. */
private class Voice {
    private var shown = 0.0
    private var at = 0L

    fun positionMs(song: Playback, now: Long): Double {
        val real = song.positionMs(now)
        val passed = (now - at) / 1e6
        val next = shown + real - song.positionMs(at)
        shown = if (song.player.state != PlayState.PLAYING || passed > 100 || abs(real - next) > 250) real else next + (real - next) * min(1.0, passed / 150)
        at = now
        return shown
    }
}

/** Every line measured for one width, and the engine's latest frame for them. */
private class LyricSheet(
    measurer: TextMeasurer,
    density: Density,
    lines: List<LyricLineItem>,
    val width: Int,
    translation: Boolean,
    romaji: Boolean,
) {
    val lines: List<MeasuredLine>
    val heights: FloatArray
    val frame: FloatArray

    /** The frame is filled and belongs to these lines. */
    var ready = false

    init {
        val scale = (BASE / 38f).coerceIn(0.75f, 1.55f)
        fun style(size: Float, weight: FontWeight, leading: Float, end: Boolean) = with(density) {
            TextStyle(
                Color.White, size.dp.toSp(), weight, lineHeight = (size * leading).dp.toSp(),
                textAlign = if (end) TextAlign.Right else TextAlign.Left,
            )
        }
        var word = 0
        this.lines = lines.map { line ->
            var bottom = 0f
            fun block(text: String, size: Float, weight: FontWeight, leading: Float, gap: Float, words: List<LyricWordItem>): Block {
                val layout = measurer.measure(
                    text, style(size, weight, leading, line.alignEnd),
                    constraints = Constraints(minWidth = width, maxWidth = width),
                )
                val top = if (bottom == 0f) 0f else bottom + with(density) { gap.dp.toPx() }
                bottom = top + layout.size.height
                return Block(layout, top, words, word, line.rtl).also { word += words.size }
            }
            MeasuredLine(
                main = block(line.text, BASE, FontWeight.Bold, 1.16f, 0f, line.words),
                background = line.background?.let {
                    block(it, (BASE * 0.67f).coerceIn(18f, 38f), FontWeight.Bold, 1.16f, (15 * scale).coerceIn(4f, 14f), line.backgroundWords)
                },
                romaji = line.romaji?.takeIf { romaji }?.let {
                    block(it, (BASE * 0.42f).coerceIn(12.5f, 24f), FontWeight.Medium, 1.22f, (3 * scale).coerceIn(2f, 10f), emptyList())
                },
                translation = line.translation?.takeIf { translation }?.let {
                    block(it, (BASE * 0.50f).coerceIn(14f, 28f), FontWeight.SemiBold, 1.22f, (4 * scale).coerceIn(3f, 14f), emptyList())
                },
                height = bottom.roundToInt(),
                end = line.alignEnd,
            )
        }
        heights = FloatArray(lines.size) { this.lines[it].height / density.density }
        frame = FloatArray(LyricsStage.HEAD + lines.size * LyricsStage.STRIDE + word)
    }

    fun value(line: Int, field: Int) = frame[LyricsStage.HEAD + line * LyricsStage.STRIDE + field]

    /** An opacity as a part of that of the sung text. */
    fun relative(line: Int, field: Int) = (value(line, field) / value(line, LyricsStage.SUNG).coerceAtLeast(0.001f)).coerceIn(0f, 1f)

    fun progress(word: Int) = frame[LyricsStage.HEAD + lines.size * LyricsStage.STRIDE + word]

    fun lineAt(y: Float): Int = lines.indices.firstOrNull {
        val top = value(it, LyricsStage.Y)
        ready && value(it, LyricsStage.MODE) > 0f && value(it, LyricsStage.CLICKABLE) > 0f && y >= top - 8 && y < top + heights[it] + 8
    } ?: -1
}

private class MeasuredLine(
    val main: Block,
    val background: Block?,
    val romaji: Block?,
    val translation: Block?,
    val height: Int,
    val end: Boolean,
) {
    private val words = main.firstWord until (background ?: main).let { it.firstWord + it.words.size }

    /** Differs as soon as the voice has moved on in this line. */
    fun sweep(sheet: LyricSheet): Float {
        var sum = 0f
        for (word in words) sum += sheet.progress(word)
        return sum
    }
}

/** Text at [top] whose words start at [firstWord] in the frame. */
private class Block(val text: TextLayoutResult, val top: Float, val words: List<LyricWordItem>, val firstWord: Int, val rtl: Boolean) {
    val bounds: List<Rect> = words.map { text.getPathForRange(it.start.toInt(), it.end).getBounds() }
    private var pathCount = -1
    private var path = Path()

    /** The area of the first [count] words. */
    fun area(count: Int): Path {
        if (count != pathCount) {
            path = text.getPathForRange(words.first().start.toInt(), words[count - 1].end)
            pathCount = count
        }
        return path
    }

    private val LyricWordItem.end get() = min((start + len).toInt(), text.layoutInput.text.length)
}

/**
 * Draws each line into its own layer. A line that only moves or fades is not
 * drawn again: the layer has the opacity of the sung text, and the other
 * opacities are drawn relative to it.
 */
private class LinePainter(private val graphics: GraphicsContext) {
    private class Line(val layer: GraphicsLayer) {
        val drawn = FloatArray(LyricsStage.STRIDE)
        var sweep = -1f
        var blur = 0f
        var swept = false
    }

    private val layers = HashMap<Int, Line>()
    private val lens = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) Lens() else null

    fun clear() {
        layers.values.forEach { graphics.releaseGraphicsLayer(it.layer) }
        layers.clear()
    }

    fun release() = clear()

    fun DrawScope.paint(sheet: LyricSheet) {
        drawDots(sheet)
        sheet.lines.forEachIndexed { index, line ->
            val mode = sheet.value(index, LyricsStage.MODE)
            if (mode == 0f) {
                layers.remove(index)?.let { graphics.releaseGraphicsLayer(it.layer) }
                return@forEachIndexed
            }
            val own = layers.getOrPut(index) {
                val layer = graphics.createGraphicsLayer().apply { compositingStrategy = CompositingStrategy.ModulateAlpha }
                Line(layer).also { it.drawn[LyricsStage.MODE] = -1f }
            }
            val blur = (sheet.value(index, LyricsStage.BLUR) * 2).roundToInt() / 2f
            val sweep = if (mode == 2f) line.sweep(sheet) else -1f
            var stale = own.drawn[LyricsStage.MODE] != mode || own.sweep != sweep || (own.blur == 0f) != (blur == 0f)
            for (field in LyricsStage.UPCOMING..LyricsStage.BACKGROUND_UPCOMING) {
                // Only words have an upcoming color.
                val used = mode == 2f || (field != LyricsStage.UPCOMING && field != LyricsStage.BACKGROUND_UPCOMING)
                if (used && abs(own.drawn[field] - sheet.relative(index, field)) > 0.01f) stale = true
            }
            if (stale) {
                own.drawn[LyricsStage.MODE] = mode
                own.sweep = sweep
                for (field in LyricsStage.UPCOMING..LyricsStage.BACKGROUND_UPCOMING) own.drawn[field] = sheet.relative(index, field)
                lens?.reset()
                own.layer.record(size = IntSize(sheet.width, line.height)) { drawLine(sheet, index, line, words = mode == 2f, sweep = blur == 0f) }
            }
            val wasSwept = own.swept
            if (stale) own.swept = blur == 0f && lens?.active == true
            if (stale && own.swept) {
                own.layer.renderEffect = lens!!.effect()
            } else if (own.blur != blur || (wasSwept && !own.swept)) {
                // Skia's sigma from the engine's, through Android's radius.
                val radius = ((blur.dp.toPx() - 0.5f) / 0.57735f).coerceAtLeast(0f)
                own.layer.renderEffect = if (blur > 0f) BlurEffect(radius, radius, TileMode.Decal) else null
            }
            own.blur = blur
            own.layer.alpha = sheet.value(index, LyricsStage.SUNG).coerceIn(0f, 1f)
            own.layer.pivotOffset = Offset(if (line.end) sheet.width.toFloat() else 0f, 0f)
            own.layer.scaleX = sheet.value(index, LyricsStage.SCALE)
            own.layer.scaleY = sheet.value(index, LyricsStage.SCALE)
            own.layer.translationY = sheet.value(index, LyricsStage.Y).dp.toPx()
            drawLayer(own.layer)
        }
    }

    private fun DrawScope.drawLine(sheet: LyricSheet, index: Int, line: MeasuredLine, words: Boolean, sweep: Boolean) {
        fun value(field: Int) = sheet.relative(index, field)
        fun draw(block: Block, sung: Float, upcoming: Float) = translate(top = block.top) {
            if (words && block.words.isNotEmpty()) drawWords(sheet, block, sung, upcoming, sweep)
            else drawText(block.text, Color.White.copy(alpha = sung.coerceIn(0f, 1f)))
        }
        draw(line.main, 1f, value(LyricsStage.UPCOMING))
        line.background?.let { draw(it, value(LyricsStage.BACKGROUND_SUNG), value(LyricsStage.BACKGROUND_UPCOMING)) }
        val detail = value(LyricsStage.DETAIL)
        line.romaji?.let { draw(it, detail, detail) }
        line.translation?.let { draw(it, detail, detail) }
    }

    private fun DrawScope.drawWords(sheet: LyricSheet, block: Block, sung: Float, upcoming: Float, sweep: Boolean) {
        val count = block.words.size
        fun progress(word: Int) = sheet.progress(block.firstWord + word)
        val done = (0 until count).firstOrNull { progress(it) < 1f } ?: count
        val begun = (done until count).firstOrNull { progress(it) <= 0f } ?: count
        val dim = Color.White.copy(alpha = upcoming)
        val lit = Color.White.copy(alpha = sung)
        if (done == count) return drawText(block.text, lit)
        if (begun == 0) return drawText(block.text, dim)
        if (done > 0) clipPath(block.area(done)) { drawText(block.text, lit) }
        clipPath(block.text.getPathForRange(block.words.first().start.toInt(), block.words[begun - 1].let { (it.start + it.len).toInt() }), ClipOp.Difference) {
            drawText(block.text, dim)
        }
        for (word in done until begun) {
            val box = block.bounds[word]
            if (box.width <= 0f) continue
            clipRect(box.left, box.top, box.right, box.bottom) {
                if (sweep && lens?.add(box.translate(0f, block.top), progress(word), upcoming, sung, block.rtl) == true) {
                    // The lens colors it.
                    drawText(block.text, Color.White)
                } else {
                    val radius = min(box.height * 0.62f, box.width * 0.65f)
                    val direction = if (block.rtl) -1 else 1
                    val center = box.center.x + direction * (progress(word) - 0.5f) * (box.width + 2 * radius)
                    drawText(
                        block.text,
                        Brush.horizontalGradient(
                            if (block.rtl) listOf(dim, lit) else listOf(lit, dim), startX = center - radius, endX = center + radius,
                        ),
                    )
                }
            }
        }
    }

    /** Three dots that fill up during an instrumental break. */
    private fun DrawScope.drawDots(sheet: LyricSheet) {
        val diameter = (BASE * 0.27f).coerceIn(9f, 14f)
        for (dot in 0..2) {
            val alpha = sheet.frame[1 + dot]
            if (alpha <= 0.01f) continue
            drawCircle(
                Color.White.copy(alpha = alpha.coerceAtMost(1f)), (diameter / 2).dp.toPx(),
                Offset((diameter * (0.5f + dot * 1.85f)).dp.toPx(), sheet.frame[0].dp.toPx()),
            )
        }
    }
}

/** The desktop's traveling lens (`sweep.rs`): it swells and lights up the word being sung. */
@RequiresApi(Build.VERSION_CODES.TIRAMISU)
private class Lens {
    private val shader = RuntimeShader(SOURCE)
    private val boxes = FloatArray(4 * MAX)
    private val levels = FloatArray(4 * MAX)
    private var count = 0

    val active get() = count > 0

    fun reset() {
        count = 0
        boxes.fill(0f)
    }

    /** False when too many words are sung at once. */
    fun add(box: Rect, progress: Float, upcoming: Float, sung: Float, rtl: Boolean): Boolean {
        if (count == MAX) return false
        floatArrayOf(box.left, box.top, box.width, box.height).copyInto(boxes, count * 4)
        floatArrayOf(progress, upcoming, sung, if (rtl) -1f else 1f).copyInto(levels, count * 4)
        count++
        return true
    }

    fun effect(): androidx.compose.ui.graphics.RenderEffect {
        shader.setFloatUniform("boxes", boxes)
        shader.setFloatUniform("levels", levels)
        return RenderEffect.createRuntimeShaderEffect(shader, "content").asComposeRenderEffect()
    }

    private companion object {
        const val MAX = 4
        const val SOURCE = """
            uniform shader content;
            uniform float4 boxes[4];
            uniform float4 levels[4];

            half4 main(float2 p) {
                half4 color = content.eval(p);
                for (int i = 0; i < 4; i++) {
                    float4 box = boxes[i];
                    float2 q = p - box.xy;
                    if (box.z <= 0.0 || q.x < 0.0 || q.x >= box.z || q.y < 0.0 || q.y >= box.w) continue;
                    float4 level = levels[i];
                    float radius = max(min(box.w * 0.62, box.z * 0.65), 1.0);
                    float2 center = float2(box.z * 0.5 + level.w * (level.x - 0.5) * (box.z + 2.0 * radius), box.w * 0.5);
                    float2 d = q - center;
                    float u = min(abs(d.x) / radius, 1.0);
                    float weight = (1.0 - u * u) * (1.0 - u * u);
                    float cover = content.eval(box.xy + center + d / (1.0 + 0.08 * weight)).a;
                    float t = clamp(0.5 - level.w * d.x / radius, 0.0, 1.0);
                    float alpha = cover * mix(level.y, level.z, t * t * (3.0 - 2.0 * t));
                    if (weight > 0.0) {
                        float light = 0.0;
                        float blur = box.w * 0.10;
                        for (int k = 0; k < 12; k++) {
                            float angle = float(k) * 2.39996;
                            float far = blur * 1.8 * sqrt((float(k) + 0.5) / 12.0);
                            light += content.eval(p + far * float2(cos(angle), sin(angle))).a;
                        }
                        alpha += (1.0 - alpha) * light / 12.0 * weight * (level.z - level.y) * 0.46;
                    }
                    color = half4(half(alpha));
                }
                return color;
            }
        """
    }
}
