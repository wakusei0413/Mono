package com.mono.mobile.ui

import android.graphics.RenderEffect
import android.graphics.RuntimeShader
import android.os.Build
import androidx.annotation.RequiresApi
import androidx.compose.animation.core.AnimationState
import androidx.compose.animation.core.animateDecay
import androidx.compose.animation.splineBasedDecay
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.clickable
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
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.BlurEffect
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.ClipOp
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.GraphicsContext
import androidx.compose.ui.graphics.Matrix
import androidx.compose.ui.graphics.Paint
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
import androidx.compose.ui.text.intl.LocaleList
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.LineBreak
import androidx.compose.ui.text.style.ResolvedTextDirection
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDirection
import androidx.compose.ui.text.style.TextOverflow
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
import kotlin.math.floor
import kotlin.math.min
import kotlin.math.roundToInt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** Beside the lines. */
private const val MARGIN = 24f

/** Around each line, for its blur and glow. It is blurred as well, so no wider than they need. */
private const val HALO = 16f

/** How far the lines fade out at the top and bottom, as in the engine's `eval_edge_fade`. */
private const val TOP_FADE = 80f
private const val BOTTOM_FADE = 104f

/** Main text size in dp; the other sizes follow it as on the desktop (`lyrics_stage.rs`). */
private const val BASE = 31f

/** Lyrics that follow the song word by word. Tap a line to jump to it. */
@Composable
fun LyricsPane(mono: MonoPlayer, playback: Playback, modifier: Modifier = Modifier, visible: Boolean = true) {
    val lyrics by mono.lyrics.collectAsStateWithLifecycle()
    val settings by mono.settings.collectAsStateWithLifecycle()
    when {
        lyrics.status == LoadStatus.Loading -> Box(modifier.fillMaxSize(), Alignment.Center) { Spinner(28.dp) }
        lyrics.status is LoadStatus.Failed -> Box(modifier.fillMaxSize().clickable { mono.core.reloadLyrics() }, Alignment.Center) {
            Text(stringResource(R.string.lyrics_failed), color = Color.White.copy(alpha = 0.6f), fontSize = 16.sp)
        }
        lyrics.lines.isEmpty() -> Box(modifier.fillMaxSize(), Alignment.Center) {
            Text(stringResource(R.string.no_lyrics), color = Color.White.copy(alpha = 0.6f), fontSize = 16.sp)
        }
        else -> Stage(
            playback, lyrics.lines, lyrics.offsetMs,
            translation = settings?.showTranslation != false, romaji = settings?.showRomaji == true, still = settings?.motion == false, visible, modifier,
        ) { positionMs ->
            mono.seek(positionMs)
            if (!playback.active) mono.play()
        }
    }
}

@Composable
private fun Stage(
    playback: Playback,
    lines: List<LyricLineItem>,
    offsetMs: Long,
    translation: Boolean,
    romaji: Boolean,
    still: Boolean,
    visible: Boolean,
    modifier: Modifier,
    onSeek: (Long) -> Unit,
) {
    val stage = remember { LyricsStage() }
    DisposableEffect(stage) { onDispose { stage.close() } }
    val graphics = LocalGraphicsContext.current
    val painter = remember(graphics) { LinePainter(graphics) }
    DisposableEffect(painter) { onDispose { painter.release() } }
    val measurer = rememberTextMeasurer(cacheSize = 0)
    val density = LocalDensity.current
    val scope = rememberCoroutineScope()
    BoxWithConstraints(modifier.fillMaxSize()) {
        // Hidden behind the comments the view is nothing wide, and text cannot be laid out in less than
        // nothing. The lines stay as they were, and are there at once when the lyrics return.
        val room = remember { intArrayOf(0) }
        val free = constraints.maxWidth - 2 * with(density) { MARGIN.dp.roundToPx() }
        if (free > 0) room[0] = free
        val width = room[0]
        if (width == 0) return@BoxWithConstraints
        val viewport = maxHeight.value
        val edges = remember(constraints.maxHeight, density) { Edges(density, constraints.maxHeight.toFloat()) }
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
            onSeek(lines[line].startMs.toLong() - offsetMs)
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
            if (shown.ready) with(painter) {
                update(shown)
                fadingEdges(edges) { paint(shown) }
            }
        }
    }
}

/**
 * Draws [content] fading out near the top and the bottom, row by row. Only
 * these two strips are drawn aside: all of the screen would cost twice as much.
 */
private inline fun DrawScope.fadingEdges(edges: Edges, content: DrawScope.() -> Unit) {
    clipRect(top = edges.top, bottom = size.height - edges.bottom) { content() }
    strip(0f, edges.top, edges.above, content)
    strip(size.height - edges.bottom, size.height, edges.below, content)
}

private inline fun DrawScope.strip(top: Float, bottom: Float, mask: Brush, content: DrawScope.() -> Unit) {
    val area = Rect(0f, top, size.width, bottom)
    drawContext.canvas.saveLayer(area, Paint())
    clipRect(top = top, bottom = bottom) {
        content()
        drawRect(mask, area.topLeft, area.size, blendMode = BlendMode.DstIn)
    }
    drawContext.canvas.restore()
}

private class Edges(density: Density, height: Float) {
    // Whole pixels: between two strips a seam would show.
    val top = floor(min(with(density) { TOP_FADE.dp.toPx() }, height * 0.4f))
    val bottom = floor(min(with(density) { BOTTOM_FADE.dp.toPx() }, height * 0.4f))
    val above = fade(0f, top)
    val below = fade(height, height - bottom)

    private fun fade(from: Float, to: Float): Brush {
        val ease = List(9) { it / 8f }.map { Color.Black.copy(alpha = it * it * (3 - 2 * it)) }
        return if (from < to) Brush.verticalGradient(ease, from, to) else Brush.verticalGradient(ease.reversed(), to, from)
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

/** Rows of about the same length that keep phrases together, instead of a last row with one word. */
private val WRAP = LineBreak(LineBreak.Strategy.Balanced, LineBreak.Strictness.Strict, LineBreak.WordBreak.Phrase)

/** Only text known to be Japanese is kept together by phrases, and gets the Japanese forms of its characters. */
private val JAPANESE = LocaleList("ja")

private fun isKana(char: Char) = char in '\u3041'..'\u30FF' && char != '・'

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

    /** [HALO] in pixels: nothing can be converted while a layer is recorded. */
    val halo = with(density) { HALO.dp.roundToPx() }
    val frame: FloatArray

    /** The frame is filled and belongs to these lines. */
    var ready = false

    init {
        val scale = (BASE / 38f).coerceIn(0.75f, 1.55f)
        fun style(size: Float, weight: FontWeight, leading: Float, end: Boolean) = with(density) {
            TextStyle(
                Color.White, size.dp.toSp(), weight, lineHeight = (size * leading).dp.toSp(),
                textAlign = if (end) TextAlign.Right else TextAlign.Left, lineBreak = WRAP,
            )
        }
        var word = 0
        this.lines = lines.map { line ->
            var bottom = 0f
            fun block(text: String, size: Float, weight: FontWeight, leading: Float, gap: Float, words: List<LyricWordItem>): Block {
                val (rows, height) = rowsOf(measurer, text, style(size, weight, leading, line.alignEnd).copy(localeList = JAPANESE.takeIf { text.any(::isKana) }), width, with(density) { size.dp.toPx() }, leading, words)
                val top = if (bottom == 0f) 0f else bottom + with(density) { gap.dp.toPx() }
                bottom = top + height
                return Block(rows, top, words.size, word, line.rtl).also { word += words.size }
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
    private val words = main.firstWord until (background ?: main).let { it.firstWord + it.words }

    /** Differs as soon as the voice has moved on in this line. */
    fun sweep(sheet: LyricSheet): Float {
        var sum = 0f
        for (word in words) sum += sheet.progress(word)
        return sum
    }
}

/** Text at [top] of a line, whose words start at [firstWord] in the frame. */
private class Block(val rows: List<Row>, val top: Float, val words: Int, val firstWord: Int, val rtl: Boolean)

/**
 * One row of a wrapped text at [y] of its block. It is laid out by itself: in a
 * layout of all rows, neither a word at the end of a row nor the strokes that
 * reach into the next row could be colored apart from the rows around them.
 */
private class Row(val text: TextLayoutResult, val y: Float, val parts: List<Part>)

/** What a row shows of a [word]: all of it, or from [from] to [to] when it goes on in another row. */
private class Part(val word: Int, val box: Rect, val from: Float, val to: Float, val reach: Path)

/** Wraps [text] to [width] and gives every character to one of the [words], brackets and the like to the one before. */
private fun rowsOf(measurer: TextMeasurer, text: String, style: TextStyle, width: Int, size: Float, leading: Float, words: List<LyricWordItem>): Pair<List<Row>, Int> {
    val whole = measurer.measure(text, style, constraints = Constraints(minWidth = width, maxWidth = width))
    val starts = words.map { it.start.toInt().coerceAtMost(text.length) }
    val ends = words.mapIndexed { i, word ->
        val end = (starts[i] + word.len.toInt()).coerceAtMost(text.length)
        val next = starts.getOrElse(i + 1) { text.length }
        if (next > end && text.substring(end, next).isNotBlank()) next else end
    }
    class Piece(val word: Int, val box: Rect, val reach: Path)
    val laid = (0 until whole.lineCount).map { row ->
        val from = whole.getLineStart(row)
        val shown = text.substring(from, whole.getLineEnd(row)).trimEnd()
        val layout = measurer.measure(
            shown, style.copy(textDirection = if (whole.getParagraphDirection(from) == ResolvedTextDirection.Rtl) TextDirection.Rtl else TextDirection.Ltr),
            TextOverflow.Visible, softWrap = false, maxLines = 1, constraints = Constraints(minWidth = width, maxWidth = width),
        )
        val pieces = words.indices.mapNotNull { word ->
            val start = ((if (word == 0) 0 else starts[word]) - from).coerceIn(0, shown.length)
            val end = (ends[word] - from).coerceIn(0, shown.length)
            if (start >= end) return@mapNotNull null
            val area = layout.getPathForRange(start, end).getBounds()
            // As high as the rows are apart, around what letters and characters fill.
            val bottom = layout.firstBaseline + size * 0.21f
            Piece(word, Rect(area.left, bottom - size * leading, area.right, bottom), layout.getPathForRange(0, end).tall(layout.size.height.toFloat()))
        }
        Triple(layout, whole.getLineBaseline(row) - layout.firstBaseline, pieces)
    }
    val widths = FloatArray(words.size)
    for ((_, _, pieces) in laid) for (piece in pieces) widths[piece.word] += piece.box.width
    val sung = FloatArray(words.size)
    return laid.map { (layout, y, pieces) ->
        Row(layout, y, pieces.map {
            val all = widths[it.word].coerceAtLeast(1f)
            val from = sung[it.word] / all
            sung[it.word] += it.box.width
            Part(it.word, it.box, from, sung[it.word] / all, it.reach)
        })
    } to whole.size.height
}

/** Strokes may leave the row, so the area of its words is higher than it. */
private fun Path.tall(height: Float) = apply {
    transform(Matrix().apply { scale(y = 3f) })
    translate(Offset(0f, -height))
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

    /** What [update] prepared. */
    fun DrawScope.paint(sheet: LyricSheet) {
        translate(MARGIN.dp.toPx()) { drawDots(sheet) }
        for (index in sheet.lines.indices) layers[index]?.let { drawLayer(it.layer) }
    }

    fun DrawScope.update(sheet: LyricSheet) {
        val halo = sheet.halo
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
                own.layer.record(size = IntSize(sheet.width + 2 * halo, line.height + 2 * halo)) {
                    translate(halo.toFloat(), halo.toFloat()) { drawLine(sheet, index, line, words = mode == 2f, sweep = blur == 0f) }
                }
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
            own.layer.pivotOffset = Offset(halo + if (line.end) sheet.width.toFloat() else 0f, halo.toFloat())
            own.layer.scaleX = sheet.value(index, LyricsStage.SCALE)
            own.layer.scaleY = sheet.value(index, LyricsStage.SCALE)
            own.layer.translationX = MARGIN.dp.toPx() - halo
            own.layer.translationY = sheet.value(index, LyricsStage.Y).dp.toPx() - halo
        }
    }

    private fun DrawScope.drawLine(sheet: LyricSheet, index: Int, line: MeasuredLine, words: Boolean, sweep: Boolean) {
        fun value(field: Int) = sheet.relative(index, field)
        fun draw(block: Block, sung: Float, upcoming: Float) {
            for (row in block.rows) translate(top = block.top + row.y) {
                if (words && row.parts.isNotEmpty()) drawWords(sheet, block, row, sung, upcoming, sweep)
                else drawText(row.text, Color.White.copy(alpha = sung.coerceIn(0f, 1f)))
            }
        }
        draw(line.main, 1f, value(LyricsStage.UPCOMING))
        line.background?.let { draw(it, value(LyricsStage.BACKGROUND_SUNG), value(LyricsStage.BACKGROUND_UPCOMING)) }
        val detail = value(LyricsStage.DETAIL)
        line.romaji?.let { draw(it, detail, detail) }
        line.translation?.let { draw(it, detail, detail) }
    }

    private fun DrawScope.drawWords(sheet: LyricSheet, block: Block, row: Row, sung: Float, upcoming: Float, sweep: Boolean) {
        val parts = row.parts
        val height = row.text.size.height.toFloat()
        fun progress(part: Part) = ((sheet.progress(block.firstWord + part.word) - part.from) / (part.to - part.from).coerceAtLeast(0.001f)).coerceIn(0f, 1f)
        val done = parts.indices.firstOrNull { progress(parts[it]) < 1f } ?: parts.size
        val begun = (done until parts.size).firstOrNull { progress(parts[it]) <= 0f } ?: parts.size
        val dim = Color.White.copy(alpha = upcoming)
        val lit = Color.White.copy(alpha = sung)
        if (done == parts.size) return drawText(row.text, lit)
        if (begun == 0) return drawText(row.text, dim)
        if (done > 0) clipPath(parts[done - 1].reach) { drawText(row.text, lit) }
        clipPath(parts[begun - 1].reach, ClipOp.Difference) { drawText(row.text, dim) }
        for (part in parts.subList(done, begun)) {
            val box = part.box
            if (box.width <= 0f) continue
            val radius = min(box.height * 0.62f, box.width * 0.65f)
            val direction = if (block.rtl) -1 else 1
            val center = box.center.x + direction * (progress(part) - 0.5f) * (box.width + 2 * radius)
            val colors = if (block.rtl) listOf(dim, lit) else listOf(lit, dim)
            val brush = Brush.horizontalGradient(colors, startX = center - radius, endX = center + radius)
            clipRect(box.left, -height, box.right, 2 * height) {
                val place = box.translate(sheet.halo.toFloat(), sheet.halo + block.top + row.y)
                if (sweep && lens?.add(place, progress(part), upcoming, sung, block.rtl) == true) {
                    // The lens colors what is inside of the box.
                    clipRect(box.left, box.top, box.right, box.bottom) { drawText(row.text, Color.White) }
                    clipRect(box.left, box.top, box.right, box.bottom, ClipOp.Difference) { drawText(row.text, brush) }
                } else {
                    drawText(row.text, brush)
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

            // Not of the rows above and below.
            float ink(float2 p, float4 box) {
                return p.y < box.y || p.y >= box.y + box.w ? 0.0 : float(content.eval(p).a);
            }

            half4 main(float2 p) {
                half4 color = content.eval(p);
                for (int i = 0; i < 4; i++) {
                    float4 box = boxes[i];
                    float2 q = p - box.xy;
                    float glow = box.w * 0.18;
                    if (box.z <= 0.0) break;
                    if (q.x < -glow || q.x >= box.z + glow || q.y < -glow || q.y >= box.w + glow) continue;
                    float4 level = levels[i];
                    float radius = max(min(box.w * 0.62, box.z * 0.65), 1.0);
                    float2 center = float2(box.z * 0.5 + level.w * (level.x - 0.5) * (box.z + 2.0 * radius), box.w * 0.5);
                    float2 d = q - center;
                    float u = min(abs(d.x) / radius, 1.0);
                    float weight = (1.0 - u * u) * (1.0 - u * u);
                    float alpha = color.a;
                    if (q.x >= 0.0 && q.x < box.z && q.y >= 0.0 && q.y < box.w) {
                        float cover = ink(box.xy + center + d / (1.0 + 0.08 * weight), box);
                        float t = clamp(0.5 - level.w * d.x / radius, 0.0, 1.0);
                        alpha = cover * mix(level.y, level.z, t * t * (3.0 - 2.0 * t));
                    }
                    if (weight > 0.0) {
                        float light = 0.0;
                        for (int k = 0; k < 28; k++) {
                            float angle = float(k) * 2.39996;
                            float part = (float(k) + 0.5) / 28.0;
                            // Fainter further out, or every sample would show as a copy of the word.
                            light += (1.0 - part) * ink(p + glow * sqrt(part) * float2(cos(angle), sin(angle)), box);
                        }
                        alpha += (1.0 - alpha) * light / 14.0 * weight * (level.z - level.y) * 0.46;
                    }
                    color = half4(half(alpha));
                }
                return color;
            }
        """
    }
}
