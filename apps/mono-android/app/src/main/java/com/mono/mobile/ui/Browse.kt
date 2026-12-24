package com.mono.mobile.ui

import android.text.format.DateFormat
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import coil3.compose.AsyncImage
import com.mono.mobile.R
import com.mono.mobile.core.CardItem
import com.mono.mobile.core.LoadStatus
import com.mono.mobile.core.PageRoute
import com.mono.mobile.core.TrackItem
import com.mono.mobile.core.coverUrl
import java.time.LocalDate
import java.time.format.DateTimeFormatter
import java.util.Locale

@Composable
fun HomeScreen(app: AppActions, bottomPadding: Dp) {
    val mono = app.mono
    val tokens = LocalTokens.current
    val home by mono.home.collectAsStateWithLifecycle()
    val library by mono.library.collectAsStateWithLifecycle()
    LazyVerticalGrid(
        columns = GridCells.Adaptive(104.dp),
        contentPadding = PaddingValues(start = 16.dp, end = 16.dp, bottom = bottomPadding),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
        modifier = Modifier.fillMaxSize(),
    ) {
        val whole: (androidx.compose.foundation.lazy.grid.LazyGridItemSpanScope.() -> GridItemSpan) = { GridItemSpan(maxLineSpan) }
        item(span = whole) {
            Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.statusBarsPadding().padding(top = 8.dp)) {
                Image(painterResource(R.drawable.mono), null, Modifier.size(42.dp))
                Text("Mono", color = tokens.foreground, fontSize = 22.sp, fontWeight = FontWeight.Bold, modifier = Modifier.weight(1f).padding(start = 8.dp))
                AccountButton(mono, app::signIn)
            }
        }
        item(span = whole) { DailyHero(app, home.daily) }
        item(span = whole) {
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                Shortcut(R.drawable.ic_radio, stringResource(R.string.radio), Modifier.weight(1f)) { app.open(PageRoute.Radio) }
                Shortcut(R.drawable.ic_heart_filled, stringResource(R.string.liked_short), Modifier.weight(1f)) { app.open(PageRoute.Liked) }
                Shortcut(R.drawable.ic_flame, stringResource(R.string.charts), Modifier.weight(1f)) { app.open(PageRoute.Charts) }
            }
        }
        if (library.created.isNotEmpty()) {
            item(span = whole) { SectionTitle(stringResource(R.string.my_playlists)) }
            items(library.created.take(3), key = { "mine ${it.id}" }) { CardTile(it) { app.open(it.route) } }
        }
        when (val status = home.status) {
            LoadStatus.Loading -> item(span = whole) { Box(Modifier.fillMaxWidth().height(160.dp), Alignment.Center) { Spinner(28.dp) } }
            is LoadStatus.Failed -> item(span = whole) { Box(Modifier.height(260.dp)) { LoadFailed(app, status) { mono.core.open(PageRoute.Home) } } }
            LoadStatus.Ready -> home.sections.forEachIndexed { index, section ->
                item(span = whole) { SectionTitle(section.title) }
                items(section.cards, key = { "$index ${it.id}" }) { CardTile(it) { app.open(it.route) } }
            }
        }
    }
}

private val HeroCover = 95.dp

/** Today's songs: the desktop's hero with a fanned deck of their covers. */
@Composable
private fun DailyHero(app: AppActions, tracks: List<TrackItem>) {
    val tokens = LocalTokens.current
    val shape = RoundedCornerShape(18.dp)
    Box(
        Modifier
            .fillMaxWidth()
            .height(168.dp)
            .clip(shape)
            .background(Color(0xFF161A21))
            .border(1.dp, Color.White.copy(alpha = 0.1f), shape)
            .clickable { app.open(PageRoute.Daily) },
    ) {
        FlowingBackdrop(tracks.firstOrNull()?.coverUrl, Modifier.matchParentSize(), moving = false)
        Box(Modifier.matchParentSize().background(Brush.horizontalGradient(0f to Color.Black.copy(alpha = 0.34f), 0.72f to Color.Transparent)))
        Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.matchParentSize().padding(horizontal = 18.dp)) {
            Column(Modifier.weight(1f).padding(end = 12.dp)) {
                val today = remember {
                    val locale = Locale.getDefault()
                    LocalDate.now().format(DateTimeFormatter.ofPattern(DateFormat.getBestDateTimePattern(locale, "MMMd EEE"), locale))
                }
                Text(today, color = Color.White.copy(alpha = 0.82f), fontSize = 13.sp, fontWeight = FontWeight.Medium)
                Text(stringResource(R.string.daily), color = Color.White, fontSize = 24.sp, lineHeight = 32.sp, fontWeight = FontWeight.Bold)
                tracks.firstOrNull()?.let {
                    Text("${it.name} — ${it.artists}", color = Color.White.copy(alpha = 0.78f), fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier
                        .padding(top = 10.dp)
                        .height(35.dp)
                        .clip(CircleShape)
                        .background(Color.White)
                        .clickable { app.mono.core.playWhenReady(PageRoute.Daily) }
                        .padding(horizontal = 15.dp),
                ) {
                    Icon(painterResource(R.drawable.ic_play), null, Modifier.size(14.dp), tokens.accent)
                    Text(stringResource(R.string.play_all), color = Color(0xFF1A1A1A), fontSize = 14.sp, fontWeight = FontWeight.SemiBold)
                }
            }
            val deck = tracks.take(3)
            Box(Modifier.width(HeroCover + 36.dp).height(HeroCover)) {
                deck.indices.reversed().forEach { i ->
                    val size = HeroCover * (1 - i * 0.085f)
                    Cover(
                        deck[i].coverUrl, size, 10.dp,
                        Modifier.align(Alignment.CenterEnd).offset(x = -(18.dp * i)).alpha(1 - i * 0.17f).clickable { app.mono.core.playTracks(tracks, i.toUInt()) },
                    )
                }
            }
        }
    }
}

@Composable
private fun Shortcut(icon: Int, text: String, modifier: Modifier, onClick: () -> Unit) {
    val tokens = LocalTokens.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(7.dp, Alignment.CenterHorizontally),
        modifier = modifier
            .height(50.dp)
            .clip(RoundedCornerShape(tokens.coverRadius))
            .background(tokens.surface)
            .clickable(onClick = onClick),
    ) {
        Icon(painterResource(icon), null, Modifier.size(19.dp), tokens.accent)
        Text(text, color = tokens.foreground, fontSize = 14.sp, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

@Composable
fun ChartsScreen(app: AppActions, bottomPadding: Dp) {
    val charts by app.mono.charts.collectAsStateWithLifecycle()
    Column(Modifier.fillMaxSize()) {
        TopBar(stringResource(R.string.charts), app::back)
        when (val status = charts.status) {
            LoadStatus.Loading -> Centered { Spinner(32.dp) }
            is LoadStatus.Failed -> LoadFailed(app, status) { app.mono.core.open(PageRoute.Charts) }
            LoadStatus.Ready -> LazyVerticalGrid(
                columns = GridCells.Adaptive(104.dp),
                contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 8.dp, bottom = bottomPadding),
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                items(charts.charts, key = { it.id }) { CardTile(it) { app.openChart(it.route) } }
            }
        }
    }
}

@Composable
fun LibraryScreen(app: AppActions, bottomPadding: Dp) {
    val mono = app.mono
    val tokens = LocalTokens.current
    val user by mono.user.collectAsStateWithLifecycle()
    val library by mono.library.collectAsStateWithLifecycle()
    var picked by rememberSaveable { mutableIntStateOf(-1) }
    // Most people collect more playlists than they make.
    val tab = if (picked >= 0) picked else if (library.created.isEmpty() && library.collected.isNotEmpty()) 1 else 0
    var naming by remember { mutableStateOf(false) }
    val cards = listOf(library.created, library.collected, library.albums, library.artists)[tab]
    LazyColumn(contentPadding = PaddingValues(bottom = bottomPadding), modifier = Modifier.fillMaxSize()) {
        item {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(14.dp),
                modifier = Modifier.statusBarsPadding().padding(start = 16.dp, end = 4.dp, top = 12.dp, bottom = 12.dp),
            ) {
                Cover(user?.avatarUrl, 50.dp, 25.dp)
                Text(
                    user?.nickname ?: stringResource(R.string.not_signed_in),
                    color = tokens.foreground, fontSize = 19.sp, fontWeight = FontWeight.Bold,
                    maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f),
                )
                if (user == null) TextButton(app::signIn) { Text(stringResource(R.string.sign_in)) }
                IconButton(R.drawable.ic_settings_2, stringResource(R.string.settings), app::openSettings)
            }
        }
        item {
            LibraryEntry(R.drawable.ic_heart_filled, stringResource(R.string.liked), library.liked?.trackCount?.toInt(), tokens.accent) { app.open(PageRoute.Liked) }
        }
        item { LibraryEntry(R.drawable.ic_clock, stringResource(R.string.recent), null, tokens.foreground) { app.open(PageRoute.Recent) } }
        item {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Tabs(
                    listOf(
                        stringResource(R.string.created), stringResource(R.string.collected_tab),
                        stringResource(R.string.albums), stringResource(R.string.artists),
                    ),
                    tab, { picked = it }, Modifier.weight(1f),
                )
                if (tab == 0 && user != null) {
                    IconButton(R.drawable.ic_plus, stringResource(R.string.new_playlist), { naming = true }, iconSize = 20.dp)
                }
            }
        }
        if (cards.isEmpty()) {
            item { Text(stringResource(R.string.nothing_here), color = tokens.muted, fontSize = 14.sp, modifier = Modifier.padding(24.dp)) }
        }
        items(cards, key = { "$tab ${it.id}" }, contentType = { "card" }) { card -> CardRow(card) { app.open(card.route) } }
    }
    if (naming) NewPlaylistDialog({ naming = false }) { mono.core.createPlaylist(it, null) }
}

@Composable
private fun LibraryEntry(icon: Int, text: String, count: Int?, tint: Color, onClick: () -> Unit) {
    val tokens = LocalTokens.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier = Modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = 16.dp, vertical = 7.dp),
    ) {
        Box(Modifier.size(48.dp).clip(RoundedCornerShape(tokens.controlRadius)).background(tint.copy(alpha = 0.14f)), Alignment.Center) {
            Icon(painterResource(icon), null, Modifier.size(22.dp), tint)
        }
        Column(Modifier.weight(1f)) {
            Text(text, color = tokens.foreground, fontSize = 16.sp)
            if (count != null) Text(stringResource(R.string.track_count, count), color = tokens.muted, fontSize = 13.sp)
        }
        Icon(painterResource(R.drawable.ic_chevron_right), null, Modifier.padding(end = 8.dp).size(18.dp), tokens.muted)
    }
}

/** A playlist, album or artist as a list row. */
@Composable
fun CardRow(card: CardItem, onClick: () -> Unit) {
    val tokens = LocalTokens.current
    val count = card.trackCount.toInt()
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier = Modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = 16.dp, vertical = 7.dp),
    ) {
        Cover(card.coverUrl, 48.dp, if (card.route is PageRoute.Artist) 24.dp else tokens.controlRadius)
        Column(Modifier.weight(1f)) {
            Text(card.title, color = tokens.foreground, fontSize = 16.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            val detail = listOfNotNull(
                if (count > 0) stringResource(R.string.track_count, count) else null,
                card.subtitle.ifEmpty { null },
            ).joinToString(" · ")
            if (detail.isNotEmpty()) Text(detail, color = tokens.muted, fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}

@Composable
private fun CardTile(card: CardItem, onClick: () -> Unit) {
    val tokens = LocalTokens.current
    Column(
        verticalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier.clip(RoundedCornerShape(tokens.coverRadius)).clickable(onClick = onClick),
    ) {
        Box {
            AsyncImage(
                model = remember(card.coverUrl) { card.coverUrl?.let { coverUrl(it, 400u) } },
                contentDescription = null,
                contentScale = ContentScale.Crop,
                modifier = Modifier.fillMaxWidth().aspectRatio(1f).clip(RoundedCornerShape(tokens.coverRadius)).background(tokens.surface),
            )
            card.playCount?.let {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(3.dp),
                    modifier = Modifier
                        .align(Alignment.TopEnd)
                        .padding(5.dp)
                        .clip(CircleShape)
                        .background(Color.Black.copy(alpha = 0.45f))
                        .padding(horizontal = 7.dp, vertical = 2.dp),
                ) {
                    Icon(painterResource(R.drawable.ic_play), null, Modifier.size(9.dp), Color.White)
                    Text(it, color = Color.White, fontSize = 11.sp, lineHeight = 14.sp)
                }
            }
        }
        Text(
            card.title, color = tokens.foreground, fontSize = 13.sp, lineHeight = 17.sp,
            minLines = 2, maxLines = 2, overflow = TextOverflow.Ellipsis)
    }
}

@Composable
fun SectionTitle(text: String) = Row(
    verticalAlignment = Alignment.CenterVertically,
    horizontalArrangement = Arrangement.spacedBy(8.dp),
    modifier = Modifier.padding(top = 6.dp),
) {
    val tokens = LocalTokens.current
    Box(Modifier.size(3.5.dp, 16.dp).clip(CircleShape).background(tokens.accent))
    Text(text, color = tokens.foreground, fontSize = 17.sp, fontWeight = FontWeight.Bold)
}

@Composable
fun Tabs(labels: List<String>, selected: Int, onSelect: (Int) -> Unit, modifier: Modifier = Modifier) {
    val tokens = LocalTokens.current
    Row(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        modifier = modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 16.dp, vertical = 7.dp),
    ) {
        labels.forEachIndexed { index, label ->
            val on = index == selected
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .height(34.dp)
                    .clip(CircleShape)
                    .background(if (on) tokens.foreground else tokens.surface)
                    .clickable { onSelect(index) }
                    .padding(horizontal = 14.dp),
            ) {
                Text(label, color = if (on) tokens.canvas else tokens.foreground, fontSize = 14.sp, fontWeight = FontWeight.Medium)
            }
        }
    }
}
