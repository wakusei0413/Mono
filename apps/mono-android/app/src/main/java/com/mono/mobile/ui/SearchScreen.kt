package com.mono.mobile.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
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
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.clearText
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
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
import com.mono.mobile.core.SearchState
import com.mono.mobile.core.SearchTab
import kotlinx.coroutines.delay

@Composable
fun SearchScreen(app: AppActions, keyword: String?, onSearch: (String) -> Unit, bottomPadding: Dp) {
    val mono = app.mono
    val search by mono.search.collectAsStateWithLifecycle()
    val focus = LocalFocusManager.current
    val query = rememberTextFieldState(keyword.orEmpty())
    var typing by remember { mutableStateOf(false) }
    fun submit(text: String) {
        if (text.isBlank()) return
        focus.clearFocus()
        typing = false
        if (query.text.toString() != text) query.setTextAndPlaceCursorAtEnd(text)
        onSearch(text.trim())
    }
    BackHandler(enabled = typing) {
        focus.clearFocus()
        typing = false
    }
    Column(Modifier.fillMaxSize().statusBarsPadding()) {
        SearchField(
            query, stringResource(R.string.search_hint), { submit(query.text.toString()) },
            Modifier.padding(horizontal = 16.dp).onFocusChanged { if (it.isFocused) typing = true },
        )
        val state = search?.takeIf { it.keyword == keyword }
        if (keyword == null || typing) {
            Suggestions(mono, query, bottomPadding, ::submit)
            return@Column
        }
        val tabs = SearchTab.entries
        Tabs(
            listOf(R.string.songs, R.string.playlists, R.string.albums, R.string.artists).map { stringResource(it) },
            tabs.indexOf(state?.tab ?: SearchTab.TRACKS), { mono.core.setSearchTab(tabs[it]) },
        )
        when (val status = state?.status) {
            null, LoadStatus.Loading -> Centered { Spinner(32.dp) }
            is LoadStatus.Failed -> LoadFailed(app, status) { mono.core.open(PageRoute.Search(keyword)) }
            LoadStatus.Ready ->
                if (state.tracks.isEmpty() && state.cards.isEmpty()) Hint(stringResource(R.string.search_no_results), keyword)
                else Results(app, state, bottomPadding)
        }
    }
}

/** Hot searches, or completions of what is being typed. */
@Composable
private fun Suggestions(mono: MonoPlayer, query: TextFieldState, bottomPadding: Dp, onPick: (String) -> Unit) {
    val tokens = LocalTokens.current
    val typed = query.text.toString().trim()
    LaunchedEffect(typed) {
        if (typed.isNotEmpty()) delay(180)
        mono.core.suggest(typed)
    }
    val suggestions by mono.suggestions.collectAsStateWithLifecycle()
    val hot = typed.isEmpty() && suggestions.keyword.isEmpty()
    LazyColumn(contentPadding = PaddingValues(bottom = bottomPadding), modifier = Modifier.fillMaxSize()) {
        if (hot && suggestions.items.isNotEmpty()) {
            item { Box(Modifier.padding(horizontal = 20.dp, vertical = 8.dp)) { SectionTitle(stringResource(R.string.hot_searches)) } }
        }
        // Until the answer to the last letter arrives the previous one stays.
        itemsIndexed(if (typed.isEmpty() && !hot) emptyList() else suggestions.items) { index, text ->
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(14.dp),
                modifier = Modifier.fillMaxWidth().clickable { onPick(text) }.padding(horizontal = 20.dp, vertical = 12.dp),
            ) {
                if (hot) {
                    Text(
                        "${index + 1}", color = if (index < 3) tokens.accent else tokens.muted, fontSize = 16.sp,
                        fontWeight = FontWeight.Bold, modifier = Modifier.width(24.dp),
                    )
                } else {
                    Icon(painterResource(R.drawable.ic_search), null, Modifier.size(17.dp), tokens.muted)
                }
                Text(text, color = tokens.foreground, fontSize = 16.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
    }
}

@Composable
private fun Results(app: AppActions, state: SearchState, bottomPadding: Dp) {
    val mono = app.mono
    val current = rememberCurrentTrack(mono)
    val liked by mono.liked.collectAsStateWithLifecycle()
    val list = rememberLazyListState()
    LaunchedEffect(state.keyword, state.tab) { list.scrollToItem(0) }
    val nearEnd by remember {
        derivedStateOf {
            val info = list.layoutInfo
            (info.visibleItemsInfo.lastOrNull()?.index ?: 0) >= info.totalItemsCount - 12
        }
    }
    if (state.canLoadMore && !state.loadingMore) {
        LaunchedEffect(nearEnd, state.tracks.size + state.cards.size) { if (nearEnd) mono.core.loadMoreSearch() }
    }
    LazyColumn(state = list, contentPadding = PaddingValues(bottom = bottomPadding), modifier = Modifier.fillMaxSize()) {
        items(state.tracks, key = { it.id }, contentType = { "track" }) { track ->
            TrackRow(
                track, current = current == track.id, liked = track.id in liked,
                onClick = { mono.core.playPage(PageRoute.Search(state.keyword), track.id) },
                onMore = { app.pick(PickedTrack(track)) },
            )
        }
        items(state.cards, key = { "card ${it.id}" }, contentType = { "card" }) { card -> CardRow(card) { app.open(card.route) } }
        if (state.loadingMore) {
            item(key = "more", contentType = "more") {
                Box(Modifier.fillMaxWidth().padding(16.dp), Alignment.Center) { Spinner(24.dp) }
            }
        }
    }
}

/** Id of the song in the player. */
@Composable
fun rememberCurrentTrack(mono: MonoPlayer): String? {
    val playback by mono.playback.collectAsStateWithLifecycle()
    return playback.track?.id
}

@Composable
fun SearchField(query: TextFieldState, hint: String, onSubmit: () -> Unit, modifier: Modifier = Modifier) {
    val tokens = LocalTokens.current
    BasicTextField(
        state = query,
        lineLimits = TextFieldLineLimits.SingleLine,
        textStyle = TextStyle(color = tokens.foreground, fontSize = 16.sp),
        cursorBrush = SolidColor(tokens.accent),
        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
        onKeyboardAction = { onSubmit() },
        modifier = modifier.padding(vertical = 8.dp),
        decorator = { field ->
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier
                    .height(46.dp)
                    .clip(RoundedCornerShape(tokens.controlRadius * 1.5f))
                    .background(tokens.surface)
                    .padding(start = 14.dp),
            ) {
                Icon(painterResource(R.drawable.ic_search), null, Modifier.size(19.dp), tokens.muted)
                Box(Modifier.weight(1f).padding(horizontal = 10.dp)) {
                    if (query.text.isEmpty()) Text(hint, color = tokens.muted, fontSize = 16.sp)
                    field()
                }
                if (query.text.isNotEmpty()) {
                    IconButton(
                        R.drawable.ic_close, stringResource(R.string.clear), { query.clearText() },
                        iconSize = 18.dp, tint = tokens.muted,
                    )
                }
            }
        },
    )
}

@Composable
fun Spinner(size: Dp) = CircularProgressIndicator(Modifier.size(size), LocalTokens.current.accent, 2.5.dp)

@Composable
fun Centered(content: @Composable () -> Unit) = Box(Modifier.fillMaxSize(), Alignment.Center) { content() }

@Composable
fun Hint(title: String, detail: String, action: @Composable () -> Unit = {}) = Centered {
    val tokens = LocalTokens.current
    Column(Modifier.padding(32.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        Text(title, color = tokens.foreground, fontSize = 18.sp, fontWeight = FontWeight.SemiBold)
        Spacer(Modifier.height(6.dp))
        Text(detail, color = tokens.muted, fontSize = 14.sp, textAlign = TextAlign.Center)
        action()
    }
}
