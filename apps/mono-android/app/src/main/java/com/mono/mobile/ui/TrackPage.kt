package com.mono.mobile.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.mono.mobile.MonoPlayer
import com.mono.mobile.R
import com.mono.mobile.core.LoadStatus
import com.mono.mobile.core.PageRoute
import com.mono.mobile.core.PageState

/** Any page made of songs: playlist, album, artist, daily, radio, recent. */
@Composable
fun TrackPageScreen(
    app: AppActions,
    route: PageRoute,
    ranked: Boolean,
    crystalVisible: Boolean,
    bottomPadding: Dp,
) {
    val mono = app.mono
    val tokens = LocalTokens.current
    val pages by mono.pages.collectAsStateWithLifecycle()
    val page = pages[route]
    val list = rememberLazyListState()
    var filtering by rememberSaveable { mutableStateOf(false) }
    var albumsTab by rememberSaveable { mutableStateOf(false) }
    val query = rememberTextFieldState()
    val scrolled by remember { derivedStateOf { list.firstVisibleItemIndex > 0 } }
    Box(Modifier.fillMaxSize()) {
        when (val status = page?.status) {
            null, LoadStatus.Loading -> Centered { Spinner(32.dp) }
            is LoadStatus.Failed -> LoadFailed(app, status) { mono.core.open(route) }
            LoadStatus.Ready -> {
                val word = query.text.toString().trim()
                val shown = remember(page.tracks, word, filtering) {
                    page.tracks.withIndex().filter { (_, t) ->
                        !filtering || word.isEmpty() ||
                            listOf(t.name, t.artists, t.album, t.alias.orEmpty()).any { it.contains(word, ignoreCase = true) }
                    }
                }
                val current = rememberCurrentTrack(mono)
                val liked by mono.liked.collectAsStateWithLifecycle()
                val owned = (route as? PageRoute.Playlist)?.id?.takeIf { page.owned }
                LazyColumn(state = list, contentPadding = PaddingValues(bottom = bottomPadding), modifier = Modifier.fillMaxSize()) {
                    item(key = "header", contentType = "header") { Header(app, page, crystalVisible && !scrolled) }
                    if (page.albums.isNotEmpty()) {
                        item(key = "tabs", contentType = "tabs") {
                            Tabs(
                                listOf(stringResource(R.string.songs), stringResource(R.string.albums)),
                                if (albumsTab) 1 else 0,
                                { albumsTab = it == 1 },
                            )
                        }
                    }
                    if (albumsTab && page.albums.isNotEmpty()) {
                        itemsIndexed(page.albums, key = { _, a -> "album ${a.id}" }, contentType = { _, _ -> "album" }) { _, album ->
                            CardRow(album) { app.open(album.route) }
                        }
                    } else {
                        if (filtering) {
                            item(key = "filter", contentType = "filter") {
                                SearchField(query, stringResource(R.string.filter_hint), {}, Modifier.padding(horizontal = 16.dp))
                            }
                        }
                        // A playlist can hold the same song twice.
                        itemsIndexed(shown, key = { _, t -> "${t.index} ${t.value.id}" }, contentType = { _, _ -> "track" }) { _, (index, track) ->
                            TrackRow(
                                track,
                                current = current == track.id,
                                liked = track.id in liked,
                                number = if (ranked) index + 1 else null,
                                onClick = { mono.core.playPage(route, track.id) },
                                onMore = { app.pick(PickedTrack(track, owned)) },
                            )
                        }
                    }
                }
            }
        }
        TopBar(
            title = if (scrolled) page?.title.orEmpty() else "",
            solid = scrolled,
            onBack = app::back,
        ) {
            if (page?.status == LoadStatus.Ready) {
                if (route == PageRoute.Recent) {
                    IconButton(R.drawable.ic_trash, stringResource(R.string.clear_recent), mono.core::clearRecent, iconSize = 19.dp)
                }
                IconButton(R.drawable.ic_refresh_cw, stringResource(R.string.refresh), mono.core::refresh, iconSize = 19.dp)
                IconButton(
                    R.drawable.ic_search, stringResource(R.string.filter_hint), { filtering = !filtering }, iconSize = 21.dp,
                    tint = if (filtering) tokens.accent else tokens.foreground,
                )
            }
        }
    }
}

@Composable
private fun Header(app: AppActions, page: PageState, crystalVisible: Boolean) {
    val tokens = LocalTokens.current
    val mono = app.mono
    val artist = page.route is PageRoute.Artist
    Box {
        FlowingBackdrop(
            page.coverUrl,
            Modifier.matchParentSize().drawWithContent {
                drawContent()
                drawRect(Brush.verticalGradient(listOf(tokens.canvas.copy(alpha = 0.25f), tokens.canvas)))
            },
            moving = false,
        )
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            modifier = Modifier.fillMaxWidth().statusBarsPadding().padding(top = 44.dp, start = 20.dp, end = 20.dp, bottom = 12.dp),
        ) {
            CrystalCover(
                page.coverUrl, 214.dp,
                round = artist,
                heart = page.route == PageRoute.Liked,
                visible = crystalVisible,
            )
            Text(
                page.title,
                color = tokens.foreground,
                fontSize = 21.sp,
                lineHeight = 27.sp,
                fontWeight = FontWeight.Bold,
                textAlign = TextAlign.Center,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            Spacer(Modifier.height(4.dp))
            Text(page.subtitle, color = tokens.muted, fontSize = 13.sp, textAlign = TextAlign.Center, maxLines = 2)
            Spacer(Modifier.height(14.dp))
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                PillButton(R.drawable.ic_play, stringResource(R.string.play_all), filled = true, enabled = page.tracks.isNotEmpty()) {
                    mono.core.playPage(page.route, null)
                }
                PillButton(R.drawable.ic_shuffle, stringResource(R.string.shuffle), enabled = page.tracks.isNotEmpty()) {
                    mono.core.shufflePage(page.route)
                }
                page.collected?.let { on ->
                    val label = when {
                        artist -> if (on) R.string.following else R.string.follow
                        else -> if (on) R.string.collected else R.string.collect
                    }
                    PillButton(if (on) R.drawable.ic_check else R.drawable.ic_plus, stringResource(label)) {
                        mono.core.toggleCollect(page.route)
                    }
                }
            }
        }
    }
}

@Composable
fun TopBar(title: String, onBack: () -> Unit, solid: Boolean = true, actions: @Composable () -> Unit = {}) {
    val tokens = LocalTokens.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier
            .fillMaxWidth()
            .background(if (solid) tokens.canvas else Color.Transparent)
            .statusBarsPadding()
            .padding(horizontal = 4.dp),
    ) {
        IconButton(R.drawable.ic_arrow_left, stringResource(R.string.back), onBack)
        Text(
            title,
            color = tokens.foreground,
            fontSize = 17.sp,
            fontWeight = FontWeight.SemiBold,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f).padding(horizontal = 4.dp),
        )
        actions()
    }
}

@Composable
fun LoadFailed(app: AppActions, status: LoadStatus.Failed, retry: () -> Unit) {
    Hint(stringResource(R.string.load_failed), status.error) {
        status.verifyUrl?.let { url -> VerifyButton { app.verify(Verification(url, retry)) } }
        val user by app.mono.user.collectAsStateWithLifecycle()
        if (user == null) TextButton(onClick = app::signIn) { Text(stringResource(R.string.sign_in)) }
        TextButton(onClick = retry) { Text(stringResource(R.string.retry)) }
    }
}

@Composable
fun PillButton(icon: Int, text: String, filled: Boolean = false, enabled: Boolean = true, onClick: () -> Unit) {
    val tokens = LocalTokens.current
    val color = if (filled) Color.White else tokens.foreground
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(7.dp),
        modifier = Modifier
            .alpha(if (enabled) 1f else 0.4f)
            .height(40.dp)
            .clip(CircleShape)
            .background(if (filled) tokens.accent else tokens.foreground.copy(alpha = 0.1f))
            .pressable(enabled, onClick)
            .padding(horizontal = 14.dp),
    ) {
        Icon(painterResource(icon), null, Modifier.size(16.dp), color)
        Text(text, color = color, fontSize = 14.sp, fontWeight = FontWeight.Medium, maxLines = 1)
    }
}
