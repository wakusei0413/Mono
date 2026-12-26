package com.mono.mobile

import android.os.Looper
import androidx.core.net.toUri
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.MediaMetadata
import androidx.media3.common.PlaybackParameters
import androidx.media3.common.Player
import androidx.media3.common.SimpleBasePlayer
import androidx.media3.common.util.UnstableApi
import com.google.common.util.concurrent.Futures
import com.google.common.util.concurrent.ListenableFuture
import com.mono.mobile.core.PlayState
import com.mono.mobile.core.RepeatMode
import com.mono.mobile.core.TrackItem
import com.mono.mobile.core.coverUrl

/**
 * Shows the Rust player to Android's media session (notification, lock screen,
 * headset buttons). The queue stays in Rust: the session only sees the current
 * track between two placeholders, which is what enables previous and next.
 */
@UnstableApi
class SessionPlayer(private val mono: MonoPlayer) : SimpleBasePlayer(Looper.getMainLooper()) {
    fun refresh() = invalidateState()

    override fun getState(): State {
        val playback = mono.playback.value
        val state = State.Builder().setAvailableCommands(COMMANDS)
        val track = playback.track ?: return state.build()
        val player = playback.player
        val playing = player.state == PlayState.PLAYING
        val position = playback.positionMs()
        return state
            .setPlaylist(listOf(PREVIOUS, item(track, player.queueIndex.toInt(), playback.durationMs), NEXT))
            .setCurrentMediaItemIndex(1)
            .setPlayWhenReady(playback.active, Player.PLAY_WHEN_READY_CHANGE_REASON_USER_REQUEST)
            .setPlaybackState(
                if (player.state == PlayState.LOADING) Player.STATE_BUFFERING else Player.STATE_READY,
            )
            .setRepeatMode(
                if (player.repeatMode == RepeatMode.ONE) Player.REPEAT_MODE_ONE else Player.REPEAT_MODE_ALL,
            )
            .setPlaybackParameters(PlaybackParameters(player.speed))
            .setShuffleModeEnabled(player.repeatMode == RepeatMode.SHUFFLE)
            .setContentPositionMs(
                if (playing) PositionSupplier.getExtrapolating(position, player.speed)
                else PositionSupplier.getConstant(position),
            )
            .build()
    }

    override fun handleSetPlayWhenReady(playWhenReady: Boolean): ListenableFuture<*> {
        if (playWhenReady) mono.play() else mono.pause()
        return Futures.immediateVoidFuture()
    }

    override fun handleStop(): ListenableFuture<*> {
        mono.pause()
        return Futures.immediateVoidFuture()
    }

    override fun handleSeek(mediaItemIndex: Int, positionMs: Long, seekCommand: Int): ListenableFuture<*> {
        when (seekCommand) {
            Player.COMMAND_SEEK_TO_NEXT, Player.COMMAND_SEEK_TO_NEXT_MEDIA_ITEM -> mono.core.next()
            Player.COMMAND_SEEK_TO_PREVIOUS, Player.COMMAND_SEEK_TO_PREVIOUS_MEDIA_ITEM -> mono.core.previous()
            else -> mono.seek(if (positionMs == C.TIME_UNSET) 0 else positionMs)
        }
        return Futures.immediateVoidFuture()
    }

    private fun item(track: TrackItem, index: Int, durationMs: Long): MediaItemData {
        val metadata = MediaMetadata.Builder()
            .setTitle(track.name)
            .setArtist(track.artists)
            .setAlbumTitle(track.album)
            .setArtworkUri(track.coverUrl?.let { coverUrl(it, 800u).toUri() })
            .build()
        val id = "${track.provider}:${track.id}"
        return MediaItemData.Builder("$index:$id")
            .setMediaItem(MediaItem.Builder().setMediaId(id).setMediaMetadata(metadata).build())
            .setDurationUs(if (durationMs > 0) durationMs * 1000 else C.TIME_UNSET)
            .setIsSeekable(true)
            .build()
    }

    private companion object {
        val PREVIOUS: MediaItemData = MediaItemData.Builder("previous").build()
        val NEXT: MediaItemData = MediaItemData.Builder("next").build()
        val COMMANDS: Player.Commands = Player.Commands.Builder()
            .addAll(
                Player.COMMAND_PLAY_PAUSE,
                Player.COMMAND_STOP,
                Player.COMMAND_SEEK_IN_CURRENT_MEDIA_ITEM,
                Player.COMMAND_SEEK_TO_NEXT,
                Player.COMMAND_SEEK_TO_NEXT_MEDIA_ITEM,
                Player.COMMAND_SEEK_TO_PREVIOUS,
                Player.COMMAND_SEEK_TO_PREVIOUS_MEDIA_ITEM,
                Player.COMMAND_GET_CURRENT_MEDIA_ITEM,
                Player.COMMAND_GET_METADATA,
                Player.COMMAND_GET_TIMELINE,
            )
            .build()
    }
}
