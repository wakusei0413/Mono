import ExpoModulesCore
import UIKit
import UniformTypeIdentifiers

/// The core for JavaScript, with the same names as `rn/MonoModule.kt`.
/// Most of its views are not here yet: `src/native/parts.ios.tsx` stands in for them.
public final class MonoModule: Module {
  private var picker: PluginPicker?

  public func definition() -> ModuleDefinition {
    Name("Mono")
    Events("state", "message")

    // JavaScript asks for this once it listens; it then gets every state as it is now.
    AsyncFunction("start") { [weak self] in
      NowPlaying.prepareAudio()
      MonoPlayer.shared.attach { name, body in self?.sendEvent(name, body) }
      NowPlaying.shared.start()
    }.runOnQueue(.main)

    Function("call") { (name: String, args: String) in try Self.call(name, Arguments(json: args)) }
    Function("coverUrl") { (url: String, px: Double) -> String in coverUrl(url: url, px: UInt32(max(0, px))) }
    Function("haptic") { (kind: String) in DispatchQueue.main.async { Self.haptic(kind) } }
    Function("look") { () -> [String: Any] in Look.now() }
    Function("setAppearance") { [weak self] (name: String) in
      Look.choose(name)
      self?.sendEvent("state", ["name": "look", "value": Look.now()])
    }
    Function("setWallpaperColors") { (_: Bool) in }
    Function("eqPresets") { () -> Any in plain(eqPresets()) }
    Function("relativeTime") { (ms: Double) -> String in
      let format = RelativeDateTimeFormatter()
      format.locale = Language.locale
      return format.localizedString(for: Date(timeIntervalSince1970: ms / 1000), relativeTo: Date())
    }
    Function("fileSize") { (bytes: Double) -> String in ByteCountFormatter.string(fromByteCount: Int64(bytes), countStyle: .file) }
    Function("language") { () -> [String: Any] in ["chosen": Language.chosen, "chinese": Language.isChinese] }
    Function("setLanguage") { (key: String) in
      Language.choose(key)
      MonoPlayer.shared.core.setLanguage(key: key)
    }
    Function("pinyin") { (texts: [String]) -> [String] in pinyin(texts: texts) }
    Function("today") { () -> String in
      let format = DateFormatter()
      format.locale = Language.locale
      format.setLocalizedDateFormatFromTemplate("MMMdEEE")
      return format.string(from: Date())
    }
    Function("version") { () -> String in Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "" }
    // Updates come with a new signature here, not from the app itself.
    Function("installUpdate") { (_: String) -> Bool in false }

    AsyncFunction("fileDetails") { (id: String, promise: Promise) in
      MonoPlayer.shared.readFileDetails(id) { promise.resolve($0.map { plain($0) }) }
    }
    AsyncFunction("cacheSize") { (promise: Promise) in
      MonoPlayer.shared.readCacheSize { promise.resolve(Double($0)) }
    }
    // Apps cannot look through an iPad's files. This folder is Mono's own in the Files app.
    AsyncFunction("musicFolders") { () -> [[String: Any]] in
      let folder = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
      let songs = FileManager.default.enumerator(at: folder, includingPropertiesForKeys: nil)?
        .compactMap { $0 as? URL }
        .filter { UTType(filenameExtension: $0.pathExtension)?.conforms(to: .audio) == true }
      return [["path": folder.path, "songs": Double(songs?.count ?? 0)]]
    }

    Function("signIn") { [weak self] (_: String) in
      DispatchQueue.main.async {
        guard let host = self?.appContext?.utilities?.currentViewController() else { return }
        SignIn.start(from: host)
      }
    }
    // `Verification.kt`, not here yet.
    AsyncFunction("verify") { (_: String) -> Bool in false }

    AsyncFunction("pickPlugin") { [weak self] (promise: Promise) in
      guard let self, let host = self.appContext?.utilities?.currentViewController() else { return promise.resolve(nil) }
      let picker = PluginPicker { promise.resolve($0) }
      self.picker = picker
      let view = UIDocumentPickerViewController(forOpeningContentTypes: [.item], asCopy: true)
      view.delegate = picker
      host.present(view, animated: true)
    }.runOnQueue(.main)

    View(TabBarView.self) {
      Events("onSelect")
      Prop("tabs") { (view: TabBarView, tabs: [TabBarItem]) in view.show(tabs) }
      Prop("selected") { (view: TabBarView, at: Int) in view.selected = at }
      Prop("tint") { (view: TabBarView, tint: UIColor) in view.color(tint) }
      Prop("dark") { (view: TabBarView, dark: Bool) in view.overrideUserInterfaceStyle = dark ? .dark : .light }
    }

    OnAppEntersBackground { MonoPlayer.shared.core.save() }
    OnDestroy { MonoPlayer.shared.detach() }
  }

  private static func haptic(_ kind: String) {
    switch kind {
    case "tick": UISelectionFeedbackGenerator().selectionChanged()
    case "snap": UIImpactFeedbackGenerator(style: .rigid).impactOccurred()
    case "lift": UIImpactFeedbackGenerator(style: .medium).impactOccurred()
    case "drop": UIImpactFeedbackGenerator(style: .light).impactOccurred()
    case "confirm": UINotificationFeedbackGenerator().notificationOccurred(.success)
    default: break
    }
  }

  private static func call(_ name: String, _ args: Arguments) throws {
    let player = MonoPlayer.shared
    let core = player.core!
    switch name {
    case "togglePlay": player.togglePlay()
    case "play": player.play()
    case "pause": player.pause()
    case "next": core.next()
    case "previous": core.previous()
    case "seek": player.seek(try args.number(0))
    case "cycleRepeatMode": player.cycleRepeatMode()
    case "open": core.open(route: try args.route(0))
    case "refresh": core.refresh()
    case "loadMoreHome": core.loadMoreHome()
    case "loadMorePage": core.loadMorePage(route: try args.route(0))
    case "setSearchTab":
      let tabs: [String: SearchTab] = ["TRACKS": .tracks, "PLAYLISTS": .playlists, "ALBUMS": .albums, "ARTISTS": .artists]
      core.setSearchTab(tab: try one(of: tabs, args.text(0)))
    case "setSearchSource": core.setSearchSource(provider: try args.textIfAny(0))
    case "loadMoreSearch": core.loadMoreSearch()
    case "playPage": core.playPage(route: try args.route(0), trackId: try args.textIfAny(1))
    case "playPageInOrder": core.playPageInOrder(route: try args.route(0), order: try args.indices(1), start: try args.index(2))
    case "setChartSource": core.setChartSource(provider: try args.text(0))
    case "shufflePage": core.shufflePage(route: try args.route(0))
    case "playSearchResult": core.playSearchResult(keyword: try args.text(0), track: try args.track(1))
    case "playTracks": core.playTracks(tracks: try args.tracks(0), start: try args.index(1))
    case "playNext": core.playNext(track: try args.track(0))
    case "playSimilar": core.playSimilar(track: try args.track(0))
    case "playQueueIndex": core.playQueueIndex(index: try args.index(0))
    case "removeFromQueue": core.removeFromQueue(index: try args.index(0))
    case "moveInQueue": core.moveInQueue(from: try args.index(0), to: try args.index(1))
    case "clearQueue": core.clearQueue()
    case "undoClearQueue": core.undoClearQueue()
    case "toggleLike": core.toggleLike(track: try args.track(0))
    case "toggleCollect": core.toggleCollect(route: try args.route(0))
    case "loadMoreComments": core.loadMoreComments()
    case "toggleCommentLike": core.toggleCommentLike(commentId: try args.text(0))
    case "toggleTranslation": core.toggleTranslation()
    case "toggleRomaji": core.toggleRomaji()
    case "adjustLyricOffset": core.adjustLyricOffset(deltaMs: Int64(try args.number(0)))
    case "setQuality":
      let qualities: [String: AudioQuality] = ["STANDARD": .standard, "HIGHER": .higher, "LOSSLESS": .lossless, "HI_RES": .hiRes]
      core.setQuality(quality: try one(of: qualities, args.text(0)))
    case "setSpeed": core.setSpeed(speed: try args.float(0))
    case "setSleepMinutes": core.setSleepMinutes(minutes: try args.index(0))
    case "sleepAfterTrack": core.sleepAfterTrack()
    case "suggest": core.suggest(keyword: try args.text(0))
    case "playWhenReady": core.playWhenReady(route: try args.route(0))
    case "postComment": core.postComment(content: try args.text(0))
    case "addToPlaylist": core.addToPlaylist(playlistId: try args.text(0), track: try args.track(1))
    case "removeFromPlaylist": core.removeFromPlaylist(provider: try args.text(0), playlistId: try args.text(1), trackId: try args.text(2))
    case "createPlaylist": core.createPlaylist(provider: try args.text(0), name: try args.text(1), track: try args.trackIfAny(2))
    case "createHybrid": core.createHybrid(name: try args.text(0), track: try args.trackIfAny(1))
    case "addToHybrid": core.addToHybrid(id: try args.text(0), track: try args.track(1))
    case "removeFromHybrid": core.removeFromHybrid(id: try args.text(0), track: try args.track(1))
    case "renamePlaylist": core.renamePlaylist(route: try args.route(0), name: try args.text(1))
    case "deletePlaylist": core.deletePlaylist(route: try args.route(0))
    case "importEq": core.importEq(text: try args.text(0))
    case "setEqPerDevice": core.setEqPerDevice(on: try args.on(0))
    case "setPreferLocal": core.setPreferLocal(on: try args.on(0))
    case "playOnline": core.playOnline()
    case "scanLoudness": core.scanLoudness()
    case "clearRecent": core.clearRecent()
    case "setMotion": core.setMotion(on: try args.on(0))
    case "setVisualEffects": core.setVisualEffects(on: try args.on(0))
    case "setAutoplay": core.setAutoplay(on: try args.on(0))
    case "setCrossfadeMs": core.setCrossfadeMs(ms: try args.index(0))
    case "setLoudness":
      let modes: [String: Loudness] = ["OFF": .off, "TRACK": .track, "ALBUM": .album]
      core.setLoudness(loudness: try one(of: modes, args.text(0)))
    case "setEqEnabled": core.setEqEnabled(on: try args.on(0))
    case "setEqPreamp": core.setEqPreamp(db: try args.float(0))
    case "setEqBand": core.setEqBand(index: try args.index(0), db: try args.float(1))
    case "applyEqPreset": core.applyEqPreset(id: try args.text(0))
    case "setExclusive": core.setExclusive(on: try args.on(0))
    case "switchProfile": core.switchProfile(provider: try args.text(0), id: try args.text(1))
    case "removeProfile": core.removeProfile(provider: try args.text(0), id: try args.text(1))
    case "setLocalFolders": core.setLocalFolders(folders: try args.texts(0))
    case "rescanLocal": core.rescanLocal()
    case "setCacheLimitMb": core.setCacheLimitMb(mb: UInt64(max(0, try args.number(0))))
    case "clearCache": core.clearCache()
    case "checkUpdate": core.checkUpdate()
    case "downloadUpdate": core.downloadUpdate()
    case "setNightlyUpdates": core.setNightlyUpdates(on: try args.on(0))
    case "setAutoCheckUpdates": core.setAutoCheckUpdates(on: try args.on(0))
    case "setAutoDownloadUpdates": core.setAutoDownloadUpdates(on: try args.on(0))
    case "setPluginEnabled": core.setPluginEnabled(id: try args.text(0), on: try args.on(1))
    case "removePlugin": core.removePlugin(id: try args.text(0), withData: try args.on(1))
    case "restorePlugin": core.restorePlugin(id: try args.text(0))
    case "findPlugin": core.findPlugin(from: try args.text(0), updateOf: try args.textIfAny(1))
    case "pluginSearchSeen": core.pluginSearchSeen()
    case "installPlugin": core.installPlugin()
    default: throw BadArgument(what: "Unknown command \(name)")
    }
  }

  private static func one<T>(of all: [String: T], _ name: String) throws -> T {
    guard let found = all[name] else { throw BadArgument(what: "Unknown name \(name)") }
    return found
  }
}

/// Hands on a copy of the file the user picks, or nil.
private final class PluginPicker: NSObject, UIDocumentPickerDelegate {
  private let done: (String?) -> Void
  init(done: @escaping (String?) -> Void) { self.done = done }
  func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) { done(urls.first?.path) }
  func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) { done(nil) }
}
