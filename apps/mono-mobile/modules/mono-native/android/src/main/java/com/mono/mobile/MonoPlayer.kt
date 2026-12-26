package com.mono.mobile

import com.mono.mobile.core.AccountItem
import com.mono.mobile.core.CacheSizeListener
import com.mono.mobile.core.ChapterItem
import com.mono.mobile.core.ChartsState
import com.mono.mobile.core.CommentsState
import com.mono.mobile.core.CoreListener
import com.mono.mobile.core.FileDetails
import com.mono.mobile.core.FileDetailsListener
import com.mono.mobile.core.HomeState
import com.mono.mobile.core.LibraryState
import com.mono.mobile.core.LoadStatus
import com.mono.mobile.core.LocalState
import com.mono.mobile.core.LoginState
import com.mono.mobile.core.LyricsState
import com.mono.mobile.core.MonoCore
import com.mono.mobile.core.PageRoute
import com.mono.mobile.core.PageState
import com.mono.mobile.core.PlayState
import com.mono.mobile.core.PlayerState
import com.mono.mobile.core.PluginPackages
import com.mono.mobile.core.PluginsState
import com.mono.mobile.core.RepeatMode
import com.mono.mobile.core.SearchState
import com.mono.mobile.core.SettingsState
import com.mono.mobile.core.TrackItem
import com.mono.mobile.core.UpdateState
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update

/** A player state and when it arrived; the position advances by itself while playing. */
data class Playback(val player: PlayerState, private val receivedAt: Long = System.nanoTime()) {
    val track get() = player.track
    val durationMs get() = player.durationMs.toLong()

    /** Playing, or loading and about to play. */
    val active get() = player.state == PlayState.PLAYING || player.state == PlayState.LOADING

    fun positionMs() = positionMs(System.nanoTime()).toLong()

    /** At [now], which is a frame's time or `System.nanoTime`. */
    fun positionMs(now: Long): Double {
        val base = player.positionMs.toDouble()
        if (player.state != PlayState.PLAYING) return base
        val at = base + ((now - receivedAt) / 1e6 - player.startsInMs.toDouble()).coerceAtLeast(0.0) * player.speed
        return if (durationMs > 0) at.coerceAtMost(durationMs.toDouble()) else at
    }
}

data class Queue(val tracks: List<TrackItem> = emptyList(), val index: Int = 0)

/** Hot searches for an empty keyword, else completions of it. */
data class Suggestions(val keyword: String, val items: List<String>)

/** The platforms of the app; [source] is the one that goes first. */
data class Platforms(val accounts: List<AccountItem> = emptyList(), private val key: String = "") {
    val source: AccountItem? get() = find(key)

    fun find(provider: String) = accounts.find { it.provider == provider }
}

data class Message(val text: String, val isError: Boolean)

/** The process-wide Rust core, with its callbacks turned into flows. */
class MonoPlayer(dataDir: String, packages: PluginPackages) : CoreListener {
    private val _playback = MutableStateFlow(
        Playback(PlayerState(null, PlayState.IDLE, 0u, 0u, 0u, 1f, RepeatMode.ALL, 0u, 0u, null, null, null)),
    )
    private val _search = MutableStateFlow<SearchState?>(null)
    private val _pages = MutableStateFlow<Map<PageRoute, PageState>>(emptyMap())
    private val _home = MutableStateFlow(HomeState(emptyList(), true, emptyList(), emptyList(), false, false, emptyList()))
    private val _libraries = MutableStateFlow<Map<String, LibraryState>>(emptyMap())
    private val _liked = MutableStateFlow<Set<String>>(emptySet())
    private val _charts = MutableStateFlow(ChartsState("", emptyList(), LoadStatus.Loading, emptyList()))
    private val _suggestions = MutableStateFlow(Suggestions("", emptyList()))
    private val _queue = MutableStateFlow(Queue())
    private val _lyrics = MutableStateFlow(LyricsState(LoadStatus.Loading, emptyList(), 0))
    private val _chapters = MutableStateFlow<List<ChapterItem>>(emptyList())
    private val _comments =
        MutableStateFlow(CommentsState(LoadStatus.Loading, 0u, emptyList(), emptyList(), false, false))
    private val _settings = MutableStateFlow<SettingsState?>(null)
    private val _local = MutableStateFlow<LocalState?>(null)
    private val _platforms = MutableStateFlow(Platforms())
    private val _login = MutableStateFlow<LoginState>(LoginState.Idle)
    private val _update = MutableStateFlow<UpdateState?>(null)
    private val _plugins = MutableStateFlow<PluginsState?>(null)
    private val _messages =
        MutableSharedFlow<Message>(extraBufferCapacity = 8, onBufferOverflow = BufferOverflow.DROP_OLDEST)

    val playback: StateFlow<Playback> = _playback.asStateFlow()
    val search: StateFlow<SearchState?> = _search.asStateFlow()

    /** The pages opened last, so that going back shows one at once. */
    val pages: StateFlow<Map<PageRoute, PageState>> = _pages.asStateFlow()
    val home: StateFlow<HomeState> = _home.asStateFlow()
    /** By platform key. */
    val libraries: StateFlow<Map<String, LibraryState>> = _libraries.asStateFlow()

    /** Every liked song by its `likeKey`. */
    val liked: StateFlow<Set<String>> = _liked.asStateFlow()
    val charts: StateFlow<ChartsState> = _charts.asStateFlow()
    val suggestions: StateFlow<Suggestions> = _suggestions.asStateFlow()
    val queue: StateFlow<Queue> = _queue.asStateFlow()
    val lyrics: StateFlow<LyricsState> = _lyrics.asStateFlow()
    val chapters: StateFlow<List<ChapterItem>> = _chapters.asStateFlow()
    val comments: StateFlow<CommentsState> = _comments.asStateFlow()
    val settings: StateFlow<SettingsState?> = _settings.asStateFlow()
    val local: StateFlow<LocalState?> = _local.asStateFlow()
    val platforms: StateFlow<Platforms> = _platforms.asStateFlow()
    val login: StateFlow<LoginState> = _login.asStateFlow()
    /** Null in an app that doesn't update itself. */
    val update: StateFlow<UpdateState?> = _update.asStateFlow()
    val plugins: StateFlow<PluginsState?> = _plugins.asStateFlow()
    val messages: SharedFlow<Message> = _messages.asSharedFlow()

    val core = MonoCore(dataDir, packages, this)

    fun togglePlay() = if (playback.value.active) pause() else play()

    fun play() {
        expect { if (it.player.state == PlayState.PAUSED) it.player.copy(state = PlayState.PLAYING) else null }
        core.play()
    }

    fun pause() {
        expect { if (it.active) it.player.copy(state = PlayState.PAUSED, positionMs = it.positionMs().toULong()) else null }
        core.pause()
    }

    fun seek(positionMs: Long) {
        val to = positionMs.coerceAtLeast(0).toULong()
        expect { it.player.copy(positionMs = to) }
        core.seek(to)
    }

    /** Shows the outcome of a command in the same frame. The core always answers with the real one. */
    private fun expect(outcome: (Playback) -> PlayerState?) = _playback.update { now -> outcome(now)?.let { Playback(it.copy(startsInMs = 0u)) } ?: now }

    fun cycleRepeatMode() = core.setRepeatMode(
        when (playback.value.player.repeatMode) {
            RepeatMode.ALL -> RepeatMode.ONE
            RepeatMode.ONE -> RepeatMode.SHUFFLE
            RepeatMode.SHUFFLE -> RepeatMode.ALL
        },
    )

    override fun onPlayer(player: PlayerState) {
        _playback.value = Playback(player)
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
        _libraries.value += library.provider to library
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

    override fun onChapters(chapters: List<ChapterItem>) {
        _chapters.value = chapters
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

    fun readFileDetails(id: String, done: (FileDetails?) -> Unit) = core.readFileDetails(id, object : FileDetailsListener {
        override fun onDetails(details: FileDetails?) = done(details)
    })

    override fun onSearch(search: SearchState) {
        _search.value = search
    }

    override fun onAccounts(accounts: List<AccountItem>, source: String) {
        _platforms.value = Platforms(accounts, source)
    }

    override fun onLocal(local: LocalState) {
        _local.value = local
    }

    override fun onLogin(state: LoginState) {
        _login.value = state
    }

    override fun onUpdate(update: UpdateState) = Updates.receive(core, update) { _update.value = it }

    override fun onPlugins(plugins: PluginsState) {
        _plugins.value = plugins
    }

    override fun onMessage(text: String, isError: Boolean) {
        _messages.tryEmit(Message(text, isError))
    }

    private companion object {
        const val KEPT_PAGES = 11
    }
}
