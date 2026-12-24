package com.mono.mobile.ui

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.boundsInRoot
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.mono.mobile.MonoPlayer
import com.mono.mobile.Playback
import com.mono.mobile.R
import com.mono.mobile.core.PageRoute
import com.mono.mobile.core.TrackItem
import kotlinx.coroutines.launch

private val MiniPlayerHeight = 57.dp
private val NavBarHeight = 60.dp

enum class Tab(val icon: Int, val filled: Int, val label: Int) {
    Home(R.drawable.ic_house, R.drawable.ic_house_filled, R.string.home),
    Search(R.drawable.ic_search, R.drawable.ic_search_filled, R.string.search),
    Library(R.drawable.ic_library, R.drawable.ic_library_filled, R.string.library),
}

/** What screens can ask of the app around them. */
interface AppActions {
    val mono: MonoPlayer
    fun open(route: PageRoute)

    /** Like [open], with the songs numbered. */
    fun openChart(route: PageRoute)
    fun back()
    fun pick(track: PickedTrack)
    fun signIn()
    fun verify(verification: Verification)
    fun openSettings()
}

/** A page above a tab's own screen. */
private data class Entry(val route: PageRoute, val ranked: Boolean = false)

private class AppState(override val mono: MonoPlayer) : AppActions {
    var tab by mutableStateOf(Tab.Home)
    private val stacks = Tab.entries.associateWith { mutableStateListOf<Entry>() }
    var keyword by mutableStateOf<String?>(null)
    var picked by mutableStateOf<PickedTrack?>(null)
    var signingIn by mutableStateOf(false)
    var settings by mutableStateOf(false)

    /** Opened by a failed request; `onVerified` tries it again. */
    var verification by mutableStateOf<Verification?>(null)

    /** Set by the player sheet, which has to give way to an opened page. */
    var collapsePlayer: () -> Unit = {}

    val stack get() = stacks.getValue(tab)
    val top get() = stack.lastOrNull()

    /** The page the core should load and keep current. */
    val route: PageRoute?
        get() = top?.route ?: when (tab) {
            Tab.Home -> PageRoute.Home
            Tab.Library -> PageRoute.Library
            Tab.Search -> keyword?.let { PageRoute.Search(it) }
        }

    fun select(next: Tab) {
        if (next == tab) stack.clear() else tab = next
    }

    private fun push(entry: Entry) {
        collapsePlayer()
        if (top != entry) stack.add(entry)
    }

    override fun open(route: PageRoute) = push(Entry(route))
    override fun openChart(route: PageRoute) = push(Entry(route, ranked = true))
    override fun back() {
        stack.removeLastOrNull()
    }

    override fun pick(track: PickedTrack) {
        picked = track
    }

    override fun signIn() {
        signingIn = true
    }

    override fun verify(verification: Verification) {
        this.verification = verification
    }

    override fun openSettings() {
        settings = true
    }
}

@Composable
fun MonoApp(mono: MonoPlayer) {
    val app = remember(mono) { AppState(mono) }
    val tokens = LocalTokens.current
    val playback by mono.playback.collectAsStateWithLifecycle()
    val snackbar = remember { SnackbarHostState() }
    LaunchedEffect(mono) {
        mono.messages.collect {
            snackbar.currentSnackbarData?.dismiss()
            launch { snackbar.showSnackbar(it.text) }
        }
    }
    val route = app.route
    LaunchedEffect(route) { route?.let(mono.core::open) }
    val bottomInset = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding()
    val track = playback.track

    BoxWithConstraints(Modifier.fillMaxSize().background(tokens.canvas)) {
        val height = constraints.maxHeight.toFloat()
        val scope = rememberCoroutineScope()
        // 0 = mini player, 1 = full now-playing page. Read only while drawing.
        val expansion = remember { Reveal(scope) }
        val open by remember { derivedStateOf { expansion.target > 0.5f } }
        val visible by remember { derivedStateOf { expansion.value > 0f } }
        val covered by remember { derivedStateOf { expansion.value == 1f } }
        val flight = remember { CoverFlight() }
        app.collapsePlayer = { if (open) expansion.settle(0f) }
        val drag = rememberDraggableState { delta -> expansion.drag(-delta / height) }
        val dragModifier = Modifier.draggable(
            state = drag,
            orientation = Orientation.Vertical,
            onDragStopped = { velocity ->
                val target = when {
                    velocity < -800f -> 1f
                    velocity > 800f -> 0f
                    else -> if (expansion.value > 0.5f) 1f else 0f
                }
                expansion.settle(target, -velocity / height)
            },
        )

        val bottomPadding = bottomInset + NavBarHeight + if (track != null) MiniPlayerHeight + 20.dp else 12.dp
        // Keeps the scroll position of every page in the stack.
        val saved = rememberSaveableStateHolder()
        AnimatedContent(
            targetState = Triple(app.tab, app.stack.size, app.top),
            transitionSpec = {
                val deeper = targetState.second.compareTo(initialState.second)
                if (targetState.first != initialState.first || deeper == 0) {
                    fadeIn(tween(160)) togetherWith fadeOut(tween(90))
                } else {
                    (fadeIn(tween(200)) + slideInHorizontally(tween(260)) { it / 8 * deeper }) togetherWith
                        (fadeOut(tween(120)) + slideOutHorizontally(tween(260)) { -it / 12 * deeper })
                }
            },
            label = "page",
        ) { (tab, depth, entry) ->
            saved.SaveableStateProvider("$tab $depth ${entry?.route}") {
                when {
                    entry?.route == PageRoute.Charts -> ChartsScreen(app, bottomPadding)
                    entry != null -> TrackPageScreen(app, entry.route, entry.ranked, crystalVisible = !open, bottomPadding)
                    tab == Tab.Home -> HomeScreen(app, bottomPadding)
                    tab == Tab.Search -> SearchScreen(app, app.keyword, { app.keyword = it }, bottomPadding)
                    else -> LibraryScreen(app, bottomPadding)
                }
            }
        }
        BackHandler(enabled = app.stack.isEmpty() && app.tab != Tab.Home) { app.tab = Tab.Home }
        BackHandler(enabled = app.stack.isNotEmpty()) { app.back() }

        Column(
            Modifier
                .align(Alignment.BottomCenter)
                .background(Brush.verticalGradient(0f to Color.Transparent, 0.4f to tokens.canvas)),
        ) {
            if (track != null) {
                MiniPlayer(
                    track = track,
                    playback = playback,
                    onToggle = mono::togglePlay,
                    onNext = mono.core::next,
                    onOpen = { expansion.settle(1f) },
                    coverModifier = Modifier
                        .onGloballyPositioned { flight.from = it.boundsInRoot() }
                        .graphicsLayer { alpha = if (visible && flight.ready) 0f else 1f },
                    modifier = dragModifier.padding(horizontal = 8.dp, vertical = 4.dp),
                )
            }
            NavBar(app)
        }

        // As on the desktop, everything else fades while the page comes in.
        if (visible && !covered) Canvas(Modifier.fillMaxSize()) { drawRect(tokens.canvas, alpha = expansion.value) }
        if (track != null) {
            // First, so that an open tab inside the page handles Back before it.
            BackHandler(enabled = open) { expansion.settle(0f) }
            // Ready before it is opened: building it would swallow the start of the motion.
            Prepared({ visible }) {
                NowPlaying(
                    app = app,
                    track = track,
                    playback = playback,
                    flight = flight,
                    shown = visible,
                    expansion = { expansion.value },
                    onCollapse = { expansion.settle(0f) },
                    modifier = dragModifier.graphicsLayer {
                        translationY = (1f - expansion.value) * size.height
                        clip = expansion.value < 1f
                        shape = RoundedCornerShape(topStart = 28.dp, topEnd = 28.dp)
                    },
                )
            }
            if (visible && !covered) FlyingCover(flight, track.coverUrl, tokens.controlRadius) { expansion.value }
        }

        if (app.settings) {
            BackHandler { app.settings = false }
            SettingsScreen(mono) { app.settings = false }
        }
        app.picked?.let { picked -> TrackMenu(mono, picked, app::open) { app.picked = null } }
        if (app.signingIn) LoginScreen(mono, onVerify = { app.verification = it }, onClose = { app.signingIn = false })
        app.verification?.let { current ->
            VerificationScreen(
                current.url,
                onClose = { app.verification = null },
                onDone = {
                    app.verification = null
                    current.onVerified()
                },
            )
        }

        SnackbarHost(
            snackbar,
            Modifier
                .align(Alignment.BottomCenter)
                .navigationBarsPadding()
                .padding(bottom = MiniPlayerHeight + NavBarHeight + 16.dp),
        )
    }
}

/** Icons only; a pill slides to the current tab, whose icon is filled. */
@Composable
private fun NavBar(app: AppState) {
    val tokens = LocalTokens.current
    BoxWithConstraints(Modifier.fillMaxWidth().navigationBarsPadding().padding(horizontal = 36.dp).height(NavBarHeight), Alignment.CenterStart) {
        val slot = maxWidth / Tab.entries.size
        val at by animateDpAsState(slot * app.tab.ordinal, spring(0.82f, 520f), label = "tab")
        Box(Modifier.offset { IntOffset(at.roundToPx(), 0) }.width(slot), Alignment.Center) {
            Box(Modifier.size(68.dp, 44.dp).clip(CircleShape).background(tokens.surface))
        }
        Row {
            Tab.entries.forEach { tab ->
                val on = app.tab == tab
                val color by animateColorAsState(if (on) tokens.foreground else tokens.muted, label = "tab color")
                Box(
                    contentAlignment = Alignment.Center,
                    modifier = Modifier
                        .width(slot)
                        .fillMaxHeight()
                        .semantics { selected = on }
                        .clickable(remember { MutableInteractionSource() }, indication = null, role = Role.Tab) { app.select(tab) },
                ) {
                    Icon(painterResource(if (on) tab.filled else tab.icon), stringResource(tab.label), Modifier.size(23.dp), color)
                }
            }
        }
    }
}

@Composable
private fun MiniPlayer(
    track: TrackItem,
    playback: Playback,
    onToggle: () -> Unit,
    onNext: () -> Unit,
    onOpen: () -> Unit,
    modifier: Modifier = Modifier,
    coverModifier: Modifier = Modifier,
) {
    val tokens = LocalTokens.current
    val position = rememberPosition(playback)
    val fraction = if (playback.durationMs > 0) position.toFloat() / playback.durationMs else 0f
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier = modifier
            .fillMaxWidth()
            .height(MiniPlayerHeight)
            .clip(RoundedCornerShape(tokens.coverRadius * 1.5f))
            .background(tokens.elevated)
            .clickable(onClickLabel = stringResource(R.string.open_player), onClick = onOpen)
            .drawBehind {
                val line = 2.dp.toPx()
                drawRect(
                    tokens.accent,
                    topLeft = Offset(0f, size.height - line),
                    size = Size(size.width * fraction.coerceIn(0f, 1f), line),
                )
            }
            .padding(start = 8.dp, end = 4.dp),
    ) {
        Cover(track.coverUrl, MiniCover, tokens.controlRadius, coverModifier)
        Column(Modifier.weight(1f)) {
            Text(
                track.name,
                color = tokens.foreground,
                fontSize = 15.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(track.artists, color = tokens.muted, fontSize = 12.5.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        Row {
            PlayButton(playback, onToggle, size = 46.dp, iconSize = 24.dp)
            IconButton(R.drawable.ic_next, stringResource(R.string.next), onNext, size = 46.dp, iconSize = 20.dp)
        }
    }
}
