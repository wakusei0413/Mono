package com.mono.mobile.ui

import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.basicMarquee
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.layout
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.setProgress
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withLink
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.min
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.mono.mobile.MonoPlayer
import com.mono.mobile.Playback
import com.mono.mobile.R
import com.mono.mobile.core.LoadStatus
import com.mono.mobile.core.PageRoute
import com.mono.mobile.core.PlayState
import com.mono.mobile.core.RepeatMode
import com.mono.mobile.core.TrackItem
import java.text.NumberFormat
import kotlinx.coroutines.launch

private const val COVER_PAGE = 0
private const val LYRICS_PAGE = 1

/** Space between the screen edge and the lyrics or comments. */
private val Inset = 24.dp

/** The cover, and the column of text and controls that lines up with it. */
private const val COLUMN = 0.82f

/**
 * The two halves of the desktop's now-playing page as two full screens: swipe
 * between the cover with its controls and the lyrics. As on the desktop, the
 * comments button turns the lyrics half into the comments.
 */
@Composable
internal fun NowPlaying(
    app: AppActions,
    track: TrackItem,
    playback: Playback,
    flight: CoverFlight,
    /** False while the page waits behind the mini player. */
    shown: Boolean,
    /** 1 when fully open. Read only while drawing. */
    expansion: () -> Float,
    onCollapse: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val mono = app.mono
    val pager = rememberPagerState { 2 }
    val scope = rememberCoroutineScope()
    var comments by rememberSaveable { mutableStateOf(false) }
    var sheet by remember { mutableStateOf<NowSheet?>(null) }
    val onCover by remember { derivedStateOf { pager.currentPage == COVER_PAGE || pager.currentPageOffsetFraction != 0f } }
    val onLyrics by remember { derivedStateOf { pager.currentPage == LYRICS_PAGE || pager.currentPageOffsetFraction != 0f } }
    fun show(page: Int) {
        scope.launch { pager.animateScrollToPage(page) }
    }
    // A swipe from the cover always leads to the lyrics.
    LaunchedEffect(pager.settledPage) { if (pager.settledPage == COVER_PAGE) comments = false }
    LaunchedEffect(shown) {
        if (shown) return@LaunchedEffect
        sheet = null
        pager.scrollToPage(COVER_PAGE)
    }
    BackHandler(enabled = shown && pager.currentPage == LYRICS_PAGE) { show(COVER_PAGE) }
    Box(modifier.fillMaxSize().onPlaced { flight.page = it }.background(LocalTokens.current.canvas)) {
        FlowingBackdrop(track.coverUrl, Modifier.fillMaxSize(), moving = shown)
        HorizontalPager(pager, Modifier.fillMaxSize(), beyondViewportPageCount = 1) { page ->
            when {
                page == COVER_PAGE -> CoverPage(
                    app, track, playback, shown && onCover, flight, expansion, onCollapse,
                    onLyrics = { show(LYRICS_PAGE) },
                    onComments = {
                        comments = true
                        show(LYRICS_PAGE)
                    },
                    onSheet = { sheet = it },
                )
                comments -> CommentsPane(mono, Modifier.systemBarsPadding().padding(horizontal = Inset))
                else -> LyricsPane(mono, playback, Modifier.statusBarsPadding().padding(horizontal = Inset), shown && onLyrics)
            }
        }
    }
    when (sheet) {
        NowSheet.Queue -> QueueSheet(mono) { sheet = null }
        NowSheet.Quality -> QualitySheet(mono) { sheet = null }
        NowSheet.Sleep -> SleepSheet(mono) { sheet = null }
        null -> {}
    }
}

private enum class NowSheet { Queue, Quality, Sleep }

@Composable
private fun CoverPage(
    app: AppActions,
    track: TrackItem,
    playback: Playback,
    visible: Boolean,
    flight: CoverFlight,
    expansion: () -> Float,
    onCollapse: () -> Unit,
    onLyrics: () -> Unit,
    onComments: () -> Unit,
    onSheet: (NowSheet) -> Unit,
) {
    val mono = app.mono
    BoxWithConstraints(Modifier.fillMaxSize().systemBarsPadding()) {
        val cover = min(maxWidth * COLUMN, maxHeight - 340.dp)
        val inset = maxWidth * (1 - COLUMN) / 2
        Column(Modifier.fillMaxSize()) {
            Header(mono, onCollapse, onSleep = { onSheet(NowSheet.Sleep) }, Modifier.arrive(expansion)) { app.pick(PickedTrack(track)) }
            Spacer(Modifier.weight(0.34f))
            Box(
                Modifier
                    .align(Alignment.CenterHorizontally)
                    .size(cover)
                    // Not in the window: the page itself slides while the cover flies.
                    .onGloballyPositioned { if (visible) flight.place(it) }
                    .graphicsLayer { alpha = if (expansion() < 1f && flight.ready) 0f else 1f },
                Alignment.Center,
            ) {
                // The stage leaves room around the block to turn, and for the reflection under the text.
                val stage = cover * CRYSTAL_STAGE
                CrystalCover(
                    track.coverUrl, stage,
                    Modifier.requiredSize(stage).clickable(remember { MutableInteractionSource() }, null, onClickLabel = stringResource(R.string.lyrics), onClick = onLyrics),
                    front = true,
                    playing = playback.player.state == PlayState.PLAYING,
                    visible = visible,
                    shown = flight.crystal,
                )
            }
            Spacer(Modifier.height(24.dp))
            Meta(app, track, playback, inset, onComments, Modifier.arrive(expansion))
            Spacer(Modifier.weight(0.28f))
            Column(Modifier.arrive(expansion).padding(horizontal = inset)) {
                Progress(mono, playback) { onSheet(NowSheet.Quality) }
                Controls(mono, playback) { onSheet(NowSheet.Queue) }
            }
            Spacer(Modifier.weight(0.20f))
        }
    }
}

@Composable
private fun Header(mono: MonoPlayer, onCollapse: () -> Unit, onSleep: () -> Unit, modifier: Modifier, onMore: () -> Unit) {
    val settings by mono.settings.collectAsStateWithLifecycle()
    val sleeping = settings?.let { it.sleepMinutes != null || it.sleepAfterTrack } == true
    val tint = if (sleeping) LocalTokens.current.accent else Color.White
    Row(verticalAlignment = Alignment.CenterVertically, modifier = modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp)) {
        IconButton(R.drawable.ic_chevron_down, stringResource(R.string.collapse), onCollapse, iconSize = 23.dp, tint = Color.White)
        Spacer(Modifier.weight(1f))
        if (sleeping) Text(settings?.let { sleepLabel(it) }.orEmpty(), color = tint, fontSize = 12.sp)
        IconButton(R.drawable.ic_moon, stringResource(R.string.sleep_timer), onSleep, iconSize = 19.dp, tint = tint)
        IconButton(R.drawable.ic_ellipsis_vertical, stringResource(R.string.more), onMore, iconSize = 19.dp, tint = Color.White)
    }
}

/** Fades in on the last part of the way, once the cover has made room. */
private fun Modifier.arrive(expansion: () -> Float) = graphicsLayer {
    alpha = ((expansion() - 0.4f) / 0.55f).coerceIn(0f, 1f)
    compositingStrategy = CompositingStrategy.ModulateAlpha
}

/** Under the cover, over its reflection: the song on the left, likes above comments on the right. */
@Composable
private fun Meta(app: AppActions, track: TrackItem, playback: Playback, inset: Dp, onComments: () -> Unit, modifier: Modifier) {
    val mono = app.mono
    val liked by mono.liked.collectAsStateWithLifecycle()
    val comments by mono.comments.collectAsStateWithLifecycle()
    val dim = Color.White.copy(alpha = 0.72f)
    fun openAlbum() {
        if (track.albumId.isNotEmpty() && track.albumId != "0") app.open(PageRoute.Album(track.albumId))
    }
    Row(
        horizontalArrangement = Arrangement.spacedBy(16.dp),
        modifier = modifier
            .fillMaxWidth()
            // Keeps the text readable over a bright reflection.
            .background(Brush.verticalGradient(listOf(Color.Transparent, Color.Black.copy(alpha = 0.26f), Color.Transparent)))
            .padding(horizontal = inset, vertical = 12.dp),
    ) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(5.dp)) {
            Text(
                track.name, color = Color.White.copy(alpha = 0.92f), fontSize = 21.5.sp, lineHeight = 30.sp, fontWeight = FontWeight.Bold,
                maxLines = 1,
                // A long name glides past instead of being cut off.
                modifier = Modifier.clickable(remember { MutableInteractionSource() }, null, onClick = ::openAlbum).basicMarquee(),
            )
            val artist = track.artistList.firstOrNull { it.id.isNotEmpty() && it.id != "0" }
            Text(
                buildAnnotatedString {
                    withLink(LinkAnnotation.Clickable("artist", TextLinkStyles()) { artist?.let { app.open(PageRoute.Artist(it.id)) } }) { append(track.artists) }
                    if (track.album.isNotEmpty()) {
                        append(" · ")
                        withLink(LinkAnnotation.Clickable("album", TextLinkStyles()) { openAlbum() }) { append(track.album) }
                    }
                },
                color = dim, fontSize = 13.5.sp, lineHeight = 22.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
        }
        // The counts end where the cover ends.
        Column(Modifier.offset(x = 8.dp), horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(5.dp)) {
            val on = track.id in liked
            Counter(
                if (on) R.drawable.ic_heart_filled else R.drawable.ic_heart, 19.dp, playback.player.likeCount,
                stringResource(if (on) R.string.unlike else R.string.like),
                if (on) LocalTokens.current.accent else Color.White.copy(alpha = 0.82f),
                Modifier.height(30.dp),
            ) { mono.core.toggleLike(track) }
            val total = comments.total.toLong().takeIf { comments.status == LoadStatus.Ready && it > 0 }
            Counter(
                R.drawable.ic_message_square, 16.dp, total?.let { NumberFormat.getIntegerInstance().format(it) },
                stringResource(R.string.comments), dim, Modifier.height(22.dp), onComments,
            )
        }
    }
}

@Composable
private fun Counter(icon: Int, iconSize: Dp, count: String?, label: String, tint: Color, modifier: Modifier, onClick: () -> Unit) = Row(
    verticalAlignment = Alignment.CenterVertically,
    horizontalArrangement = Arrangement.spacedBy(5.dp),
    modifier = modifier.clip(CircleShape).clickable(role = Role.Button, onClickLabel = label, onClick = onClick).padding(horizontal = 8.dp),
) {
    Icon(painterResource(icon), label, Modifier.size(iconSize), tint)
    if (count != null) Text(count, color = tint, fontSize = 13.sp, lineHeight = 15.sp, fontWeight = FontWeight.SemiBold, maxLines = 1)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun QueueSheet(mono: MonoPlayer, onClose: () -> Unit) {
    val queue by mono.queue.collectAsStateWithLifecycle()
    val tokens = LocalTokens.current
    val list = rememberLazyListState((queue.index - 2).coerceAtLeast(0))
    ModalBottomSheet(onDismissRequest = onClose, containerColor = tokens.elevated) {
        Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.padding(end = 8.dp)) {
            Box(Modifier.weight(1f)) { SheetTitle(stringResource(R.string.queue_count, queue.tracks.size)) }
            IconButton(R.drawable.ic_trash, stringResource(R.string.clear_queue), {
                mono.core.clearQueue()
                onClose()
            }, iconSize = 20.dp, tint = tokens.muted)
        }
        LazyColumn(state = list, modifier = Modifier.navigationBarsPadding().fillMaxWidth()) {
            itemsIndexed(queue.tracks, contentType = { _, _ -> "track" }) { index, track ->
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.fillMaxWidth().clickable { mono.core.playQueueIndex(index.toUInt()) }.padding(start = 20.dp, end = 8.dp),
                ) {
                    val current = index == queue.index
                    Column(Modifier.weight(1f).padding(vertical = 8.dp)) {
                        Text(
                            track.name, color = if (current) tokens.accent else tokens.foreground, fontSize = 15.sp,
                            maxLines = 1, overflow = TextOverflow.Ellipsis,
                        )
                        Text(track.artists, color = tokens.muted, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                    IconButton(R.drawable.ic_close, stringResource(R.string.remove), { mono.core.removeFromQueue(index.toUInt()) }, iconSize = 16.dp, tint = tokens.muted)
                }
            }
        }
    }
}

@Composable
private fun Progress(mono: MonoPlayer, playback: Playback, onQuality: () -> Unit) {
    val settings by mono.settings.collectAsStateWithLifecycle()
    val position = rememberPosition(playback)
    val duration = playback.durationMs.coerceAtLeast(1)
    var dragged by remember { mutableStateOf<Float?>(null) }
    val fraction = dragged ?: (position.toFloat() / duration).coerceIn(0f, 1f)
    Column {
        SeekBar(
            fraction = fraction,
            dragging = dragged != null,
            label = stringResource(R.string.progress),
            onDrag = { dragged = it },
            onDone = { commit ->
                dragged?.takeIf { commit }?.let { mono.core.seek((it * duration).toLong().toULong()) }
                dragged = null
            },
        )
        val dim = Color.White.copy(alpha = 0.6f)
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Text(formatTime((fraction * duration).toLong()), Modifier.weight(1f), color = dim, fontSize = 12.sp)
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(5.dp),
                modifier = Modifier.clip(CircleShape).clickable(onClick = onQuality).padding(horizontal = 12.dp, vertical = 5.dp),
            ) {
                Icon(painterResource(R.drawable.ic_audio_lines), null, Modifier.size(14.dp), dim)
                val quality = (playback.player.quality ?: settings?.quality)?.let { qualityName(it) }.orEmpty()
                Text(listOfNotNull(quality, playback.player.substitute).joinToString(" · "), color = dim, fontSize = 12.sp, maxLines = 1)
            }
            Text(formatTime(playback.durationMs), Modifier.weight(1f), color = dim, fontSize = 12.sp, textAlign = TextAlign.End)
        }
    }
}

/** A thin bar that thickens under the finger. Tap or drag anywhere on it. */
@Composable
private fun SeekBar(
    fraction: Float,
    dragging: Boolean,
    label: String,
    onDrag: (Float) -> Unit,
    onDone: (commit: Boolean) -> Unit,
) {
    val height by animateDpAsState(if (dragging) 9.dp else 4.5.dp, label = "seek bar")
    val drag by rememberUpdatedState(onDrag)
    val done by rememberUpdatedState(onDone)
    Canvas(
        Modifier
            .fillMaxWidth()
            .height(28.dp)
            .semantics {
                contentDescription = label
                progressBarRangeInfo = ProgressBarRangeInfo(fraction, 0f..1f)
                setProgress {
                    drag(it.coerceIn(0f, 1f))
                    done(true)
                    true
                }
            }
            .pointerInput(Unit) {
                detectTapGestures { at ->
                    drag((at.x / size.width).coerceIn(0f, 1f))
                    done(true)
                }
            }
            .pointerInput(Unit) {
                detectHorizontalDragGestures(
                    onDragEnd = { done(true) },
                    onDragCancel = { done(false) },
                ) { change, _ ->
                    change.consume()
                    drag((change.position.x / size.width).coerceIn(0f, 1f))
                }
            },
    ) {
        val bar = height.toPx()
        val top = (size.height - bar) / 2
        val radius = CornerRadius(bar / 2)
        drawRoundRect(Color.White.copy(alpha = 0.18f), Offset(0f, top), Size(size.width, bar), radius)
        clipRect(right = size.width * fraction) {
            drawRoundRect(Color.White, Offset(0f, top), Size(size.width, bar), radius)
        }
    }
}

/** The desktop's transport row: mode, previous, play, next, queue. */
@Composable
private fun Controls(mono: MonoPlayer, playback: Playback, onQueue: () -> Unit) {
    val dim = Color.White.copy(alpha = 0.7f)
    val mode = playback.player.repeatMode
    val (icon, label) = when (mode) {
        RepeatMode.ALL -> R.drawable.ic_repeat to R.string.mode_all
        RepeatMode.ONE -> R.drawable.ic_repeat_one to R.string.mode_one
        RepeatMode.SHUFFLE -> R.drawable.ic_shuffle to R.string.mode_shuffle
    }
    Row(
        // The outer icons end where the cover ends.
        Modifier.fillMaxWidth().layout { measurable, constraints ->
            val out = 14.dp.roundToPx()
            val row = measurable.measure(constraints.copy(minWidth = constraints.maxWidth + out * 2, maxWidth = constraints.maxWidth + out * 2))
            layout(constraints.maxWidth, row.height) { row.place(-out, 0) }
        },
        Arrangement.SpaceBetween, Alignment.CenterVertically,
    ) {
        IconButton(
            icon, stringResource(label), mono::cycleRepeatMode, size = 48.dp, iconSize = 20.dp, tint = if (mode == RepeatMode.ALL) dim else Color.White,
            modifier = Modifier.clip(CircleShape).background(Color.White.copy(alpha = if (mode == RepeatMode.ALL) 0f else 0.14f)),
        )
        IconButton(R.drawable.ic_previous, stringResource(R.string.previous), mono.core::previous, size = 56.dp, iconSize = 26.dp, tint = Color.White)
        Box(Modifier.clip(CircleShape).background(Color.White)) {
            PlayButton(playback, mono::togglePlay, size = 63.dp, iconSize = 28.dp, tint = Color(0xFF151719))
        }
        IconButton(R.drawable.ic_next, stringResource(R.string.next), mono.core::next, size = 56.dp, iconSize = 26.dp, tint = Color.White)
        IconButton(R.drawable.ic_list_music, stringResource(R.string.queue), onQueue, size = 48.dp, iconSize = 20.dp, tint = dim)
    }
}

@Composable
fun PlayButton(
    playback: Playback,
    onToggle: () -> Unit,
    size: Dp,
    iconSize: Dp,
    tint: Color = LocalTokens.current.foreground,
) {
    Box(contentAlignment = Alignment.Center) {
        if (playback.player.state == PlayState.LOADING) Spinner(size - 8.dp)
        IconButton(
            if (playback.active) R.drawable.ic_pause else R.drawable.ic_play,
            stringResource(if (playback.active) R.string.pause else R.string.play),
            onToggle, size = size, iconSize = iconSize, tint = tint,
        )
    }
}
