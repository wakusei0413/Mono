package com.mono.mobile.ui

import android.content.Intent
import androidx.annotation.DrawableRes
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.mono.mobile.MonoPlayer
import com.mono.mobile.R
import com.mono.mobile.core.PageRoute
import com.mono.mobile.core.TrackItem

/** One song in a list; [number] replaces the cover. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun TrackRow(
    track: TrackItem,
    current: Boolean,
    liked: Boolean,
    onClick: () -> Unit,
    onMore: () -> Unit,
    modifier: Modifier = Modifier,
    number: Int? = null,
) {
    val tokens = LocalTokens.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier = modifier
            .fillMaxWidth()
            .combinedClickable(onClick = onClick, onLongClick = onMore)
            .padding(start = 16.dp, top = 6.dp, bottom = 6.dp),
    ) {
        if (number != null) {
            Text(
                "$number",
                color = if (number <= 3) tokens.accent else tokens.muted,
                fontSize = 16.sp,
                fontWeight = if (number <= 3) FontWeight.Bold else FontWeight.Normal,
                textAlign = TextAlign.Center,
                maxLines = 1,
                modifier = Modifier.width(32.dp),
            )
        } else {
            Cover(track.coverUrl, 46.dp, tokens.controlRadius)
        }
        Column(Modifier.weight(1f)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                Text(
                    track.name,
                    color = if (current) tokens.accent else tokens.foreground,
                    fontSize = 16.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false),
                )
                if (track.vip) VipBadge()
            }
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                if (liked) Icon(painterResource(R.drawable.ic_heart_filled), null, Modifier.size(12.dp), tokens.accent)
                Text(
                    listOf(track.artists, track.album).filter { it.isNotEmpty() }.joinToString(" · "),
                    color = tokens.muted,
                    fontSize = 13.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        IconButton(R.drawable.ic_ellipsis_vertical, stringResource(R.string.more), onMore, size = 44.dp, iconSize = 17.dp, tint = tokens.muted)
    }
}

@Composable
private fun VipBadge() {
    val tokens = LocalTokens.current
    Text(
        "VIP",
        color = tokens.accent,
        fontSize = 10.sp,
        lineHeight = 12.sp,
        fontWeight = FontWeight.SemiBold,
        modifier = Modifier
            .clip(RoundedCornerShape(4.dp))
            .background(tokens.accent.copy(alpha = 0.16f))
            .padding(horizontal = 4.dp, vertical = 1.dp),
    )
}

/** A song and, when it was picked in the user's own playlist, that playlist. */
data class PickedTrack(val track: TrackItem, val playlistId: String? = null)

/** Everything one can do with a song. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun TrackMenu(mono: MonoPlayer, picked: PickedTrack, onOpen: (PageRoute) -> Unit, onClose: () -> Unit) {
    val track = picked.track
    val context = LocalContext.current
    val tokens = LocalTokens.current
    val liked by mono.liked.collectAsStateWithLifecycle()
    var choosing by remember { mutableStateOf(false) }
    if (choosing) {
        PlaylistPicker(mono, track, onClose)
        return
    }
    fun act(action: () -> Unit) {
        onClose()
        action()
    }
    ModalBottomSheet(
        onDismissRequest = onClose,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        containerColor = tokens.elevated,
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            modifier = Modifier.padding(start = 20.dp, end = 20.dp, bottom = 12.dp),
        ) {
            Cover(track.coverUrl, 48.dp, tokens.controlRadius)
            Column {
                Text(track.name, color = tokens.foreground, fontSize = 16.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(track.artists, color = tokens.muted, fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
        LazyColumn(Modifier.navigationBarsPadding()) {
            item { MenuRow(R.drawable.ic_list_end, stringResource(R.string.play_next)) { act { mono.core.playNext(track) } } }
            item {
                val on = track.id in liked
                MenuRow(
                    if (on) R.drawable.ic_heart_filled else R.drawable.ic_heart,
                    stringResource(if (on) R.string.unlike else R.string.like),
                    tint = if (on) tokens.accent else tokens.foreground,
                ) { act { mono.core.toggleLike(track) } }
            }
            item { MenuRow(R.drawable.ic_list_plus, stringResource(R.string.add_to_playlist)) { choosing = true } }
            picked.playlistId?.let { playlist ->
                item {
                    MenuRow(R.drawable.ic_trash, stringResource(R.string.remove_from_playlist)) {
                        act { mono.core.removeFromPlaylist(playlist, track.id) }
                    }
                }
            }
            item { MenuRow(R.drawable.ic_radio, stringResource(R.string.play_similar)) { act { mono.core.playSimilar(track) } } }
            items(track.artistList.filter { it.id.isNotEmpty() && it.id != "0" }) { artist ->
                MenuRow(R.drawable.ic_mic_vocal, stringResource(R.string.artist_named, artist.name)) {
                    act { onOpen(PageRoute.Artist(artist.id)) }
                }
            }
            if (track.albumId.isNotEmpty() && track.albumId != "0") {
                item {
                    MenuRow(R.drawable.ic_disc_3, stringResource(R.string.album_named, track.album)) {
                        act { onOpen(PageRoute.Album(track.albumId)) }
                    }
                }
            }
            item {
                MenuRow(R.drawable.ic_share_2, stringResource(R.string.share)) {
                    act {
                        val text = "${track.name} - ${track.artists} https://music.163.com/song?id=${track.id}"
                        val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, text)
                        context.startActivity(Intent.createChooser(send, null))
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun PlaylistPicker(mono: MonoPlayer, track: TrackItem, onClose: () -> Unit) {
    val library by mono.library.collectAsStateWithLifecycle()
    val tokens = LocalTokens.current
    var naming by remember { mutableStateOf(false) }
    if (naming) {
        NewPlaylistDialog(onClose) { mono.core.createPlaylist(it, track) }
        return
    }
    ModalBottomSheet(onDismissRequest = onClose, containerColor = tokens.elevated) {
        SheetTitle(stringResource(R.string.add_to_playlist))
        LazyColumn(Modifier.navigationBarsPadding()) {
            item { MenuRow(R.drawable.ic_plus, stringResource(R.string.new_playlist)) { naming = true } }
            items(library.created, key = { it.id }) { playlist ->
                CardRow(playlist) {
                    mono.core.addToPlaylist(playlist.id, track)
                    onClose()
                }
            }
        }
    }
}

@Composable
fun NewPlaylistDialog(onClose: () -> Unit, onCreate: (String) -> Unit) {
    var name by remember { mutableStateOf("") }
    AlertDialog(
        onDismissRequest = onClose,
        containerColor = LocalTokens.current.elevated,
        title = { Text(stringResource(R.string.new_playlist)) },
        text = {
            OutlinedTextField(name, { name = it }, singleLine = true, label = { Text(stringResource(R.string.playlist_name)) })
        },
        dismissButton = { TextButton(onClose) { Text(stringResource(R.string.cancel)) } },
        confirmButton = {
            TextButton(
                enabled = name.isNotBlank(),
                onClick = {
                    onCreate(name)
                    onClose()
                },
            ) { Text(stringResource(R.string.create)) }
        },
    )
}

@Composable
fun SheetTitle(text: String) = Text(
    text,
    color = LocalTokens.current.foreground,
    fontSize = 17.sp,
    fontWeight = FontWeight.SemiBold,
    modifier = Modifier.padding(horizontal = 20.dp, vertical = 8.dp),
)

@Composable
fun MenuRow(
    @DrawableRes icon: Int,
    text: String,
    modifier: Modifier = Modifier,
    tint: Color = LocalTokens.current.foreground,
    trailing: @Composable () -> Unit = {},
    onClick: () -> Unit,
) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(16.dp),
        modifier = modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = 20.dp, vertical = 13.dp),
    ) {
        Icon(painterResource(icon), null, Modifier.size(21.dp), tint)
        Text(
            text,
            color = LocalTokens.current.foreground,
            fontSize = 16.sp,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        Box { trailing() }
    }
}
