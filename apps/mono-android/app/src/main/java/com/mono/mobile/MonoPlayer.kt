package com.mono.mobile

import android.os.SystemClock
import com.mono.mobile.core.CacheSizeListener
import com.mono.mobile.core.ChartsState
import com.mono.mobile.core.CommentsState
import com.mono.mobile.core.CoreListener
import com.mono.mobile.core.HomeState
import com.mono.mobile.core.LibraryState
import com.mono.mobile.core.LoadStatus
import com.mono.mobile.core.LoginState
import com.mono.mobile.core.LyricsState
import com.mono.mobile.core.MonoCore
import com.mono.mobile.core.PageRoute
import com.mono.mobile.core.PageState
import com.mono.mobile.core.PlayState
import com.mono.mobile.core.PlayerState
import com.mono.mobile.core.RepeatMode
import com.mono.mobile.core.SearchState
import com.mono.mobile.core.SettingsState
import com.mono.mobile.core.TrackItem
import com.mono.mobile.core.UserItem
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow

/** A player state and when it arrived; the position advances by itself while playing. */
data class Playback(val player: PlayerState, private val receivedAt: Long) {
    val track get() = player.track
    val durationMs get() = player.durationMs.toLong()

    /** Playing, or loading and about to play. */
    val active get() = player.state == PlayState.PLAYING || player.state == PlayState.LOADING

    fun positionMs(): Long {
        val base = player.positionMs.toLong()
        if (player.state != PlayState.PLAYING) return base
        val now = base + SystemClock.elapsedRealtime() - receivedAt
        return if (durationMs > 0) now.coerceAtMost(durationMs) else now
    }
}

data class Queue(val tracks: List<TrackItem> = emptyList(), val index: Int = 0)

/** Hot searches for an empty keyword, else completions of it. */
data class Suggestions(val keyword: String, val items: List<String>)

data class Message(val text: String, val isError: Boolean)

/** The process-wide Rust core, with its callbacks turned into flows. */
class MonoPlayer(dataDir: String) : CoreListener {
    private val _playback = MutableStateFlow(
        Playback(
            PlayerState(null, PlayState.IDLE, 0u, 0u, RepeatMode.ALL, 0u, 0u, null, null, null),
            SystemClock.elapsedRealtime(),
        ),
    )
    private val _search = MutableStateFlow<SearchState?>(null)
    private val _pages = MutableStateFlow<Map<PageRoute, PageState>>(emptyMap())
    private val _home = MutableStateFlow(HomeState(LoadStatus.Loading, emptyList(), emptyList()))
    private val _library =
        MutableStateFlow(LibraryState(null, emptyList(), emptyList(), emptyList(), emptyList()))
    private val _liked = MutableStateFlow<Set<String>>(emptySet())
    private val _charts = MutableStateFlow(ChartsState(LoadStatus.Loading, emptyList()))
    private val _suggestions = MutableStateFlow(Suggestions("", emptyList()))
    private val _queue = MutableStateFlow(Queue())
    private val _lyrics = MutableStateFlow(LyricsState(LoadStatus.Loading, emptyList(), 0))
    private val _comments =
        MutableStateFlow(CommentsState(LoadStatus.Loading, 0u, emptyList(), emptyList(), false, false))
    private val _settings = MutableStateFlow<SettingsState?>(null)
    private val _user = MutableStateFlow<UserItem?>(null)
    private val _login = MutableStateFlow<LoginState>(LoginState.Idle)
    private val _sessionExpired = MutableStateFlow(false)
    private val _messages =
        MutableSharedFlow<Message>(extraBufferCapacity = 8, onBufferOverflow = BufferOverflow.DROP_OLDEST)

    val playback: StateFlow<Playback> = _playback.asStateFlow()
    val search: StateFlow<SearchState?> = _search.asStateFlow()

    /** The pages opened last, so that going back shows one at once. */
    val pages: StateFlow<Map<PageRoute, PageState>> = _pages.asStateFlow()
    val home: StateFlow<HomeState> = _home.asStateFlow()
    val library: StateFlow<LibraryState> = _library.asStateFlow()
    val liked: StateFlow<Set<String>> = _liked.asStateFlow()
    val charts: StateFlow<ChartsState> = _charts.asStateFlow()
    val suggestions: StateFlow<Suggestions> = _suggestions.asStateFlow()
    val queue: StateFlow<Queue> = _queue.asStateFlow()
    val lyrics: StateFlow<LyricsState> = _lyrics.asStateFlow()
    val comments: StateFlow<CommentsState> = _comments.asStateFlow()
    val settings: StateFlow<SettingsState?> = _settings.asStateFlow()
    val user: StateFlow<UserItem?> = _user.asStateFlow()
    val login: StateFlow<LoginState> = _login.asStateFlow()

    /** NetEase rejected the saved session; cleared by the next sign-in. */
    val sessionExpired: StateFlow<Boolean> = _sessionExpired.asStateFlow()
    val messages: SharedFlow<Message> = _messages.asSharedFlow()

    val core = MonoCore(dataDir, this)

    fun togglePlay() = if (playback.value.active) core.pause() else core.play()

    fun cycleRepeatMode() = core.setRepeatMode(
        when (playback.value.player.repeatMode) {
            RepeatMode.ALL -> RepeatMode.ONE
            RepeatMode.ONE -> RepeatMode.SHUFFLE
            RepeatMode.SHUFFLE -> RepeatMode.ALL
        },
    )

    override fun onPlayer(player: PlayerState) {
        _playback.value = Playback(player, SystemClock.elapsedRealtime())
    }

    override fun onPage(page: PageState) {
        val others = _pages.value - page.route
        // Insertion order is the order of use: drop the oldest.
        _pages.value = others.entries.toList().takeLast(KEPT_PAGES).associate { it.toPair() } + (page.route to page)
    }

    override fun onHome(home: HomeState) {
        _home.value = home
    }

    override fun onLibrary(library: LibraryState) {
        _library.value = library
    }

    override fun onLiked(ids: List<String>) {
        _liked.value = ids.toHashSet()
    }

    override fun onCharts(charts: ChartsState) {
        _charts.value = charts
    }

    override fun onSuggestions(keyword: String, items: List<String>) {
        _suggestions.value = Suggestions(keyword, items)
    }

    override fun onQueue(tracks: List<TrackItem>, index: UInt) {
        _queue.value = Queue(tracks, index.toInt())
    }

    override fun onLyrics(lyrics: LyricsState) {
        _lyrics.value = lyrics
    }

    override fun onComments(comments: CommentsState) {
        _comments.value = comments
    }

    override fun onSettings(settings: SettingsState) {
        _settings.value = settings
    }

    fun readCacheSize(done: (Long) -> Unit) = core.readCacheSize(object : CacheSizeListener {
        override fun onCacheSize(bytes: ULong) = done(bytes.toLong())
    })

    override fun onSearch(search: SearchState) {
        _search.value = search
    }

    override fun onAccount(user: UserItem?) {
        _user.value = user
    }

    override fun onLogin(state: LoginState) {
        if (state == LoginState.Done) _sessionExpired.value = false
        _login.value = state
    }

    override fun onSessionExpired() {
        _sessionExpired.value = true
    }

    override fun onMessage(text: String, isError: Boolean) {
        _messages.tryEmit(Message(text, isError))
    }

    private companion object {
        const val KEPT_PAGES = 11
    }
}
