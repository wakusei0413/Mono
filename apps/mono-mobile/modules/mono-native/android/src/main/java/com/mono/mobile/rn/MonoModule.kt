package com.mono.mobile.rn

import android.app.Activity
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.text.format.DateFormat
import android.text.format.DateUtils
import android.text.format.Formatter
import android.view.HapticFeedbackConstants
import androidx.compose.ui.graphics.Color
import androidx.media3.session.MediaController
import androidx.media3.session.SessionToken
import com.google.common.util.concurrent.ListenableFuture
import com.mono.mobile.Language
import com.mono.mobile.LocalMusic
import com.mono.mobile.Mono
import com.mono.mobile.MonoPlayer
import com.mono.mobile.PlaybackService
import com.mono.mobile.Updates
import com.mono.mobile.core.AudioQuality
import com.mono.mobile.core.LoadStatus
import com.mono.mobile.core.Loudness
import com.mono.mobile.core.PageRoute
import com.mono.mobile.core.PageState
import com.mono.mobile.core.SearchTab
import com.mono.mobile.core.coverUrl
import com.mono.mobile.core.eqPresets
import com.mono.mobile.core.pinyin
import com.mono.mobile.ui.Appearance
import com.mono.mobile.ui.Posters
import com.mono.mobile.ui.WallpaperColors
import expo.modules.kotlin.Promise
import expo.modules.kotlin.exception.Exceptions
import expo.modules.kotlin.functions.Coroutine
import expo.modules.kotlin.modules.Module
import expo.modules.kotlin.modules.ModuleDefinition
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import org.json.JSONArray
import java.io.File
import java.io.IOException
import java.time.LocalDate
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlin.math.roundToInt

/**
 * The core for JavaScript: every state by its name, and every command through `call`.
 * It carries no screens' logic, so that most changes to the app need no new build.
 */
class MonoModule : Module() {
    private lateinit var mono: MonoPlayer
    private lateinit var states: Map<String, Flow<Any?>>
    private var scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)

    /** Being connected is what keeps [PlaybackService] running while the app is open. */
    private var controller: ListenableFuture<MediaController>? = null

    /** Colors and appearance; the wallpaper can change while the app is away. */
    private val look = MutableStateFlow<Map<String, Any?>>(emptyMap())

    /** Waits for the platform's verification page to be completed. */
    private var verifying: Promise? = null

    /** Waits for a plugin file to be picked. */
    private var picking: Promise? = null

    private val context: Context get() = appContext.reactContext ?: throw Exceptions.ReactContextLost()

    /** Android's own feedback, which follows the user's settings and what the motor can do. */
    private fun haptic(kind: String) {
        val sdk = Build.VERSION.SDK_INT
        val constant = when (kind) {
            "tick" -> if (sdk >= 34) HapticFeedbackConstants.SEGMENT_TICK else HapticFeedbackConstants.CLOCK_TICK
            "snap" -> if (sdk >= 34) HapticFeedbackConstants.GESTURE_THRESHOLD_ACTIVATE else HapticFeedbackConstants.CLOCK_TICK
            "lift" -> if (sdk >= 34) HapticFeedbackConstants.DRAG_START else HapticFeedbackConstants.LONG_PRESS
            "drop" -> if (sdk >= 30) HapticFeedbackConstants.GESTURE_END else HapticFeedbackConstants.CLOCK_TICK
            "confirm" -> if (sdk >= 30) HapticFeedbackConstants.CONFIRM else HapticFeedbackConstants.VIRTUAL_KEY
            else -> return
        }
        val view = appContext.currentActivity?.window?.decorView ?: return
        view.post { view.performHapticFeedback(constant) }
    }

    override fun definition() = ModuleDefinition {
        Name("Mono")
        Events("state", "message")

        // JavaScript asks for this once it listens; every flow then starts with its current value.
        AsyncFunction("start") {
            ensureStarted()
            Updates.report(mono.core)
            states = states()
            connect()
            scope.cancel()
            scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
            states.forEach { (name, flow) ->
                scope.launch { flow.collect { sendEvent("state", mapOf("name" to name, "value" to it)) } }
            }
            scope.launch { mono.messages.collect { sendEvent("message", mapOf("text" to it.text, "isError" to it.isError)) } }
            Unit
        }.runOnQueue(expo.modules.kotlin.functions.Queues.MAIN)

        // As text, since Expo's own conversion refuses the nulls inside of records.
        Function("call") { name: String, args: String -> call(name, fromJson(JSONArray(args)) as List<*>) }
        Function("coverUrl") { url: String, px: Int -> coverUrl(url, px.toUInt()) }

        Function("haptic") { kind: String -> haptic(kind) }

        // Asked for before the first frame, so that the app never starts in the wrong colors.
        Function("look") { look() }
        Function("setAppearance") { name: String ->
            Appearance.choose(context, Appearance.valueOf(name))
            look()
        }
        Function("setWallpaperColors") { on: Boolean ->
            WallpaperColors.choose(context, on)
            look()
        }
        // The page with this cover is about to open.
        Function("prepare") { url: String, round: Boolean, crystalDp: Double? ->
            appContext.mainQueue.launch {
                Posters.backdrop(context, url)
                if (crystalDp == null) return@launch
                val px = (crystalDp * context.resources.displayMetrics.density).roundToInt()
                Posters.crystal(context, url, round, false, px)
            }
            Unit
        }
        Function("eqPresets") { plain(eqPresets()) }
        Function("relativeTime") { ms: Double ->
            DateUtils.getRelativeTimeSpanString(ms.toLong(), System.currentTimeMillis(), DateUtils.MINUTE_IN_MILLIS).toString()
        }
        Function("fileSize") { bytes: Double -> Formatter.formatShortFileSize(context, bytes.toLong()) }
        // Read before the first text is drawn; another choice needs the interface to start again.
        Function("language") { mapOf("chosen" to Language.chosen(context), "chinese" to Language.isChinese(context)) }
        Function("setLanguage") { key: String ->
            Language.choose(context, key)
            Mono.player.core.setLanguage(key)
        }
        Function("pinyin") { texts: List<String> -> pinyin(texts) }
        AsyncFunction("fileDetails") { id: String, promise: Promise -> readyPlayer().readFileDetails(id) { promise.resolve(it?.let(::plain)) } }
        Function("today") {
            val locale = Locale.getDefault()
            LocalDate.now().format(DateTimeFormatter.ofPattern(DateFormat.getBestDateTimePattern(locale, "MMMd EEE"), locale))
        }
        Function("version") { Updates.version(context) }
        // It is on the screen: the next start needs no way back.
        Function("interfaceWorks") { Updates.confirm() }
        Function("installUpdate") { path: String -> Updates.install(appContext.currentActivity ?: throw Exceptions.MissingActivity(), path) }
        AsyncFunction("cacheSize") { promise: Promise -> readyPlayer().readCacheSize { promise.resolve(it.toDouble()) } }
        AsyncFunction("musicFolders") Coroutine { -> LocalMusic.folders(context).map { mapOf("path" to it.path, "songs" to it.songs) } }

        // Signing in stays native: camera, web page and passwords never pass through JavaScript.
        Function("signIn") { provider: String -> screen(ScreenActivity.SIGN_IN, provider, null) }
        AsyncFunction("verify") { url: String, promise: Promise ->
            verifying?.resolve(false)
            verifying = promise
            screen(ScreenActivity.VERIFY, url, VERIFIED)
        }

        // A copy of the file the user picks, for the core to read; null when they don't.
        AsyncFunction("pickPlugin") { promise: Promise ->
            val activity = appContext.currentActivity ?: throw Exceptions.MissingActivity()
            // Android has no type for plugins.
            val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
            activity.startActivityForResult(intent, PLUGIN_FILE)
            picking?.resolve(null)
            picking = promise
        }

        OnActivityResult { _, (code, result, data) ->
            when (code) {
                VERIFIED -> {
                    verifying?.resolve(result == Activity.RESULT_OK)
                    verifying = null
                }
                PLUGIN_FILE -> {
                    val promise = picking ?: return@OnActivityResult
                    picking = null
                    val file = data?.data?.takeIf { result == Activity.RESULT_OK }
                    if (file == null) promise.resolve(null) else scope.launch(Dispatchers.IO) { copyPlugin(file, promise) }
                }
            }
        }

        OnActivityEntersForeground {
            look()
            connect()
            appContext.currentActivity?.let(Updates::resume)
        }
        OnActivityEntersBackground {
            controller?.let(MediaController::releaseFuture)
            controller = null
            if (::mono.isInitialized) mono.core.save()
        }
        OnDestroy {
            controller?.let(MediaController::releaseFuture)
            controller = null
            verifying?.resolve(false)
            verifying = null
            picking?.resolve(null)
            picking = null
            scope.cancel()
        }

        View(CrystalView::class) {
            Events("onReady")
            Prop("url") { view: CrystalView, url: String? -> view.url = url }
            Prop("playing") { view: CrystalView, on: Boolean? -> view.playing = on ?: false }
            Prop("page") { view: CrystalView, on: Boolean? -> view.page = on ?: false }
            Prop("round") { view: CrystalView, on: Boolean? -> view.round = on ?: false }
            Prop("heart") { view: CrystalView, on: Boolean? -> view.heart = on ?: false }
            Prop("upright") { view: CrystalView, on: Boolean? -> view.upright = on ?: false }
            Prop("turn") { view: CrystalView, part: Float? -> view.turn = part ?: 1f }
            Prop("active") { view: CrystalView, on: Boolean -> view.active = on }
            OnViewDidUpdateProps { view: CrystalView -> view.update() }
        }
        View(BackdropView::class) {
            Prop("url") { view: BackdropView, url: String? -> view.url = url }
            Prop("active") { view: BackdropView, on: Boolean -> view.active = on }
            Prop("still") { view: BackdropView, on: Boolean? -> view.still = on ?: false }
            OnViewDidUpdateProps { view: BackdropView -> view.update() }
        }
        View(LyricsView::class) {
            Prop("active") { view: LyricsView, on: Boolean -> view.active = on }
        }

        // Material's own components, in the size JavaScript gives them.
        View(SeekBarView::class) {
            Events("onDrag")
            Prop("active") { view: SeekBarView, on: Boolean -> view.active = on }
            Prop("motion") { view: SeekBarView, on: Boolean -> view.motion = on }
            Prop("label") { view: SeekBarView, text: String -> view.label = text }
        }
        View(FadersView::class) {
            Events("onGain")
            Prop("dark") { view: FadersView, on: Boolean -> view.dark = on }
            Prop("vertical") { view: FadersView, on: Boolean? -> view.vertical = on ?: false }
            Prop("values") { view: FadersView, values: List<Double> -> view.values = values }
            Prop("labels") { view: FadersView, labels: List<String> -> view.labels = labels }
        }
        View(SwitchView::class) {
            Prop("dark") { view: SwitchView, on: Boolean -> view.dark = on }
            Prop("on") { view: SwitchView, on: Boolean -> view.on = on }
            Prop("icon") { view: SwitchView, svg: String? -> view.icon = svg }
        }
        View(ConnectedView::class) {
            Events("onChoose")
            Prop("dark") { view: ConnectedView, on: Boolean -> view.dark = on }
            Prop("choices") { view: ConnectedView, choices: List<ChoiceRecord> -> view.choices = choices }
            Prop("selected") { view: ConnectedView, at: Int -> view.selected = at }
            Prop("fill") { view: ConnectedView, on: Boolean? -> view.fill = on ?: false }
        }
        View(ButtonView::class) {
            Events("onTap")
            Prop("dark") { view: ButtonView, on: Boolean -> view.dark = on }
            Prop("kind") { view: ButtonView, kind: String -> view.kind = ButtonKind.valueOf(kind) }
            Prop("text") { view: ButtonView, text: String -> view.text = text }
            Prop("icon") { view: ButtonView, svg: String? -> view.icon = svg }
            Prop("usable") { view: ButtonView, on: Boolean -> view.enabledNow = on }
            Prop("tint") { view: ButtonView, color: Int? -> view.color = color?.let(::Color) ?: Color.Unspecified }
            Prop("fill") { view: ButtonView, color: Int? -> view.fill = color?.let(::Color) ?: Color.Unspecified }
        }
        View(PlayButtonView::class) {
            Prop("play") { view: PlayButtonView, svg: String -> view.play = svg }
            Prop("pause") { view: PlayButtonView, svg: String -> view.pause = svg }
            Prop("label") { view: PlayButtonView, text: String -> view.label = text }
            Prop("iconSize") { view: PlayButtonView, dp: Double -> view.iconSize = dp }
            Prop("tint") { view: PlayButtonView, color: Int -> view.color = Color(color) }
            Prop("fill") { view: PlayButtonView, color: Int -> view.fill = Color(color) }
        }
        View(NavBarView::class) {
            Events("onTab")
            Prop("dark") { view: NavBarView, value: Boolean -> view.dark = value }
            Prop("tabs") { view: NavBarView, value: List<TabRecord> -> view.tabs = value }
            Prop("selected") { view: NavBarView, value: Int -> view.selected = value }
        }
        View(SnackbarView::class) {
            Events("onAction")
            Prop("dark") { view: SnackbarView, value: Boolean -> view.dark = value }
            Prop("text") { view: SnackbarView, value: String -> view.text = value }
            Prop("action") { view: SnackbarView, value: String? -> view.action = value }
        }
        View(DialogView::class) {
            Events("onAnswer")
            Prop("dark") { view: DialogView, value: Boolean -> view.dark = value }
            Prop("title") { view: DialogView, value: String -> view.title = value }
            Prop("detail") { view: DialogView, value: String? -> view.detail = value }
            Prop("label") { view: DialogView, value: String? -> view.label = value }
            Prop("initial") { view: DialogView, value: String? -> view.initial = value ?: "" }
            Prop("lines") { view: DialogView, value: Int? -> view.lines = value ?: 1 }
            Prop("action") { view: DialogView, value: String -> view.action = value }
            Prop("cancel") { view: DialogView, value: String -> view.cancel = value }
            Prop("harmless") { view: DialogView, value: Boolean? -> view.harmless = value ?: false }
        }
        View(OptionsView::class) {
            Events("onPick", "onClosed")
            Prop("dark") { view: OptionsView, value: Boolean -> view.dark = value }
            Prop("title") { view: OptionsView, value: String -> view.title = value }
            Prop("options") { view: OptionsView, value: List<OptionRecord> -> view.options = value }
            Prop("selected") { view: OptionsView, value: Int -> view.selected = value }
            Prop("check") { view: OptionsView, value: String -> view.check = value }
        }
        View(MenuView::class) {
            Events("onPick", "onClosed")
            Prop("dark") { view: MenuView, value: Boolean -> view.dark = value }
            Prop("title") { view: MenuView, value: String? -> view.title = value }
            Prop("groups") { view: MenuView, value: List<List<MenuItemRecord>> -> view.groups = value }
        }
        View(ActionsView::class) {
            Events("onTap")
            Prop("dark") { view: ActionsView, on: Boolean -> view.dark = on }
            Prop("items") { view: ActionsView, items: List<ActionRecord> -> view.items = items }
            Prop("fill") { view: ActionsView, color: Int -> view.fill = Color(color) }
            Prop("tint") { view: ActionsView, color: Int -> view.tint = Color(color) }
        }
        View(SpinnerView::class) {
            Prop("dark") { view: SpinnerView, on: Boolean -> view.dark = on }
        }
    }

    private fun copyPlugin(from: Uri, promise: Promise) {
        val copy = File(context.cacheDir, "picked.monoplugin")
        try {
            val input = context.contentResolver.openInputStream(from) ?: throw IOException("the file cannot be opened")
            // The core refuses larger ones, so there is no need for all of those.
            input.use { source ->
                copy.outputStream().use { target ->
                    val buffer = ByteArray(1 shl 16)
                    var copied = 0
                    while (copied <= LARGEST_PLUGIN) {
                        val count = source.read(buffer)
                        if (count < 0) break
                        target.write(buffer, 0, count)
                        copied += count
                    }
                }
            }
            promise.resolve(copy.path)
        } catch (e: Exception) {
            // Other apps provide the file, with errors of their own.
            promise.reject("ERR_PLUGIN_FILE", e.message, e)
        }
    }

    private fun ensureStarted(): MonoPlayer {
        Mono.start(context)
        look()
        return Mono.player.also { mono = it }
    }

    private fun readyPlayer(): MonoPlayer = if (::mono.isInitialized) mono else ensureStarted()

    private fun look(): Map<String, Any?> = lookOf(context).also { look.value = it }

    private fun screen(kind: String, argument: String, request: Int?) {
        val activity = appContext.currentActivity ?: throw Exceptions.MissingActivity()
        val intent = Intent(activity, ScreenActivity::class.java).putExtra(kind, argument)
        if (request == null) activity.startActivity(intent) else activity.startActivityForResult(intent, request)
    }

    /** A page can hold thousands of songs, so only those that changed cross over. */
    private fun changedPages(): Flow<Any?> = flow {
        var sent = emptyMap<PageRoute, PageState>()
        mono.pages.collect { now ->
            val changed = now.filter { (route, page) -> sent[route] !== page }.values
            sent = now
            if (changed.isNotEmpty()) emit(plain(changed))
        }
    }

    private fun connect() {
        if (controller != null || !::mono.isInitialized) return
        val token = SessionToken(context, ComponentName(context, PlaybackService::class.java))
        controller = MediaController.Builder(context, token).buildAsync()
    }

    private fun states(): Map<String, Flow<Any?>> = mapOf(
        // `at` lets JavaScript advance the position by itself between two events.
        "player" to mono.playback.map { playback ->
            (plain(playback.player) as Map<*, *>) + mapOf(
                "positionMs" to playback.positionMs().toDouble(),
                "at" to System.currentTimeMillis().toDouble(),
            )
        },
        // Not records of the core: the release build renames the fields of these.
        "queue" to mono.queue.map { mapOf("tracks" to plain(it.tracks), "index" to it.index) },
        "liked" to mono.liked.map(::plain),
        "home" to mono.home.map(::plain),
        "libraries" to mono.libraries.map { all -> all.mapValues { plain(it.value) } },
        "pages" to changedPages(),
        "search" to mono.search.map(::plain),
        "chapters" to mono.chapters.map(::plain),
        "comments" to mono.comments.map(::plain),
        "settings" to mono.settings.map(::plain),
        "accounts" to mono.platforms.map { plain(it.accounts) },
        "source" to mono.platforms.map { it.source?.provider },
        "charts" to mono.charts.map(::plain),
        "suggestions" to mono.suggestions.map { mapOf("keyword" to it.keyword, "items" to it.items) },
        "local" to mono.local.map(::plain),
        "lyricOffset" to mono.lyrics.map { it.offsetMs.toDouble() },
        // Unknown while they load.
        "hasLyrics" to mono.lyrics.map { if (it.status == LoadStatus.Loading) null else it.lines.isNotEmpty() },
        "update" to mono.update.map(::plain),
        "plugins" to mono.plugins.map(::plain),
        "look" to look,
    )

    private fun call(name: String, args: List<Any?>) {
        val player = readyPlayer()
        val core = player.core
        fun text(at: Int) = args[at] as String
        fun number(at: Int) = (args[at] as Number).toDouble()
        fun map(at: Int) = args[at] as Map<*, *>
        when (name) {
            "togglePlay" -> player.togglePlay()
            "play" -> player.play()
            "pause" -> player.pause()
            "next" -> core.next()
            "previous" -> core.previous()
            "seek" -> player.seek(number(0).toLong())
            "cycleRepeatMode" -> player.cycleRepeatMode()
            "open" -> core.open(route(map(0)))
            "refresh" -> core.refresh()
            "loadMoreHome" -> core.loadMoreHome()
            "loadMorePage" -> core.loadMorePage(route(map(0)))
            "setSearchTab" -> core.setSearchTab(SearchTab.valueOf(text(0)))
            "setSearchSource" -> core.setSearchSource(args[0] as String?)
            "loadMoreSearch" -> core.loadMoreSearch()
            "playPage" -> core.playPage(route(map(0)), args.getOrNull(1) as String?)
            "playPageInOrder" -> core.playPageInOrder(route(map(0)), (args[1] as List<*>).map { (it as Number).toInt().toUInt() }, number(2).toInt().toUInt())
            "setChartSource" -> core.setChartSource(text(0))
            "shufflePage" -> core.shufflePage(route(map(0)))
            "playSearchResult" -> core.playSearchResult(text(0), track(map(1)))
            "playTracks" -> core.playTracks((args[0] as List<*>).map { track(it as Map<*, *>) }, number(1).toInt().toUInt())
            "playNext" -> core.playNext(track(map(0)))
            "playSimilar" -> core.playSimilar(track(map(0)))
            "playQueueIndex" -> core.playQueueIndex(number(0).toInt().toUInt())
            "removeFromQueue" -> core.removeFromQueue(number(0).toInt().toUInt())
            "moveInQueue" -> core.moveInQueue(number(0).toInt().toUInt(), number(1).toInt().toUInt())
            "clearQueue" -> core.clearQueue()
            "undoClearQueue" -> core.undoClearQueue()
            "toggleLike" -> core.toggleLike(track(map(0)))
            "toggleCollect" -> core.toggleCollect(route(map(0)))
            "loadMoreComments" -> core.loadMoreComments()
            "toggleCommentLike" -> core.toggleCommentLike(text(0))
            "toggleTranslation" -> core.toggleTranslation()
            "toggleRomaji" -> core.toggleRomaji()
            "adjustLyricOffset" -> core.adjustLyricOffset(number(0).toLong())
            "setQuality" -> core.setQuality(AudioQuality.valueOf(text(0)))
            "setSpeed" -> core.setSpeed(number(0).toFloat())
            "setSleepMinutes" -> core.setSleepMinutes(number(0).toInt().toUInt())
            "sleepAfterTrack" -> core.sleepAfterTrack()
            "suggest" -> core.suggest(text(0))
            "playWhenReady" -> core.playWhenReady(route(map(0)))
            "postComment" -> core.postComment(text(0))
            "addToPlaylist" -> core.addToPlaylist(text(0), track(map(1)))
            "removeFromPlaylist" -> core.removeFromPlaylist(text(0), text(1), text(2))
            "createPlaylist" -> core.createPlaylist(text(0), text(1), (args.getOrNull(2) as Map<*, *>?)?.let(::track))
            "createHybrid" -> core.createHybrid(text(0), (args.getOrNull(1) as Map<*, *>?)?.let(::track))
            "addToHybrid" -> core.addToHybrid(text(0), track(map(1)))
            "removeFromHybrid" -> core.removeFromHybrid(text(0), track(map(1)))
            "renamePlaylist" -> core.renamePlaylist(route(map(0)), text(1))
            "deletePlaylist" -> core.deletePlaylist(route(map(0)))
            "importEq" -> core.importEq(text(0))
            "setEqPerDevice" -> core.setEqPerDevice(args[0] as Boolean)
            "setPreferLocal" -> core.setPreferLocal(args[0] as Boolean)
            "playOnline" -> core.playOnline()
            "scanLoudness" -> core.scanLoudness()
            "clearRecent" -> core.clearRecent()
            "setMotion" -> core.setMotion(args[0] as Boolean)
            "setVisualEffects" -> core.setVisualEffects(args[0] as Boolean)
            "setAutoplay" -> core.setAutoplay(args[0] as Boolean)
            "setCrossfadeMs" -> core.setCrossfadeMs(number(0).toInt().toUInt())
            "setLoudness" -> core.setLoudness(Loudness.valueOf(text(0)))
            "setEqEnabled" -> core.setEqEnabled(args[0] as Boolean)
            "setEqPreamp" -> core.setEqPreamp(number(0).toFloat())
            "setEqBand" -> core.setEqBand(number(0).toInt().toUInt(), number(1).toFloat())
            "applyEqPreset" -> core.applyEqPreset(text(0))
            "setExclusive" -> core.setExclusive(args[0] as Boolean)
            "switchProfile" -> core.switchProfile(text(0), text(1))
            "removeProfile" -> core.removeProfile(text(0), text(1))
            "setLocalFolders" -> core.setLocalFolders((args[0] as List<*>).map { it as String })
            "rescanLocal" -> core.rescanLocal()
            "setCacheLimitMb" -> core.setCacheLimitMb(number(0).toLong().toULong())
            "clearCache" -> core.clearCache()
            "checkUpdate" -> core.checkUpdate()
            "downloadUpdate" -> core.downloadUpdate()
            "setNightlyUpdates" -> core.setNightlyUpdates(args[0] as Boolean)
            "setAutoCheckUpdates" -> core.setAutoCheckUpdates(args[0] as Boolean)
            "setAutoDownloadUpdates" -> core.setAutoDownloadUpdates(args[0] as Boolean)
            "setPluginEnabled" -> core.setPluginEnabled(text(0), args[1] as Boolean)
            "removePlugin" -> core.removePlugin(text(0), args[1] as Boolean)
            "restorePlugin" -> core.restorePlugin(text(0))
            "findPlugin" -> core.findPlugin(text(0), args.getOrNull(1) as String?)
            "pluginSearchSeen" -> core.pluginSearchSeen()
            "installPlugin" -> core.installPlugin()
            else -> throw IllegalArgumentException("Unknown command $name")
        }
    }

    private companion object {
        const val VERIFIED = 0x4d6f
        const val PLUGIN_FILE = 0x4d70

        /** `MAX_SIZE` of crates/mono-plugin-host. */
        const val LARGEST_PLUGIN = 32 shl 20
    }
}
