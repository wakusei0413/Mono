import Foundation

/// The files that come with the app: the plugins and the design tokens.
enum Assets {
  static func read(_ name: String) -> Data? {
    let outer = Bundle(for: MonoPlayer.self)
    guard let url = outer.url(forResource: "MonoAssets", withExtension: "bundle") ?? Bundle.main.url(forResource: "MonoAssets", withExtension: "bundle"),
          let bundle = Bundle(url: url) else { return nil }
    return try? Data(contentsOf: bundle.bundleURL.appendingPathComponent(name))
  }
}

private final class Packages: PluginPackages {
  func read(name: String) -> Data? { Assets.read(name) }
}

private final class Answer<T>: @unchecked Sendable {
  let done: (T) -> Void
  init(_ done: @escaping (T) -> Void) { self.done = done }
}
extension Answer: CacheSizeListener where T == UInt64 {
  func onCacheSize(bytes: UInt64) { done(bytes) }
}
extension Answer: FileDetailsListener where T == FileDetails? {
  func onDetails(details: FileDetails?) { done(details) }
}

/// The process-wide Rust core, the counterpart of `MonoPlayer.kt`: it keeps the last value of
/// every state and passes each change on to JavaScript.
final class MonoPlayer: CoreListener, @unchecked Sendable {
  static let shared = MonoPlayer()

  private let lock = NSRecursiveLock()
  /// The states JavaScript knows, as it gets them. `player`, `pages` are made when they are sent.
  private var states: [String: Any] = [
    "liked": [String](), "chapters": [Any](), "accounts": [Any](), "libraries": [String: Any](),
    "queue": ["tracks": [Any](), "index": 0] as [String: Any], "suggestions": ["keyword": "", "items": [String]()] as [String: Any],
  ]
  private var pages: [(route: PageRoute, page: Any)] = []
  private var player: PlayerState?
  private var receivedAt = Date()
  private var send: ((String, [String: Any]) -> Void)?
  private(set) var core: MonoCore!
  /// Follows the player for the lock screen.
  var onPlayback: (() -> Void)?

  private init() {
    let home = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0].appendingPathComponent("mono")
    try? FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
    core = MonoCore(dataDir: home.path, packages: Packages(), listener: self)
  }

  /// JavaScript listens: it gets every state as it is now, then what changes.
  func attach(_ send: @escaping (String, [String: Any]) -> Void) {
    lock.withLock {
      self.send = send
      for (name, value) in states { emit(name, value) }
      if !pages.isEmpty { emit("pages", pages.map(\.page)) }
      if player != nil { emitPlayer() }
    }
  }

  func detach() { lock.withLock { send = nil } }

  private func emit(_ name: String, _ value: Any) { send?("state", ["name": name, "value": value]) }

  private func set(_ name: String, _ value: Any) {
    lock.withLock {
      states[name] = value
      emit(name, value)
    }
  }

  // MARK: - Playback

  var playback: (player: PlayerState, positionMs: Double)? {
    lock.withLock { player.map { ($0, position(of: $0)) } }
  }

  var isActive: Bool {
    let state = lock.withLock { player?.state }
    return state == .playing || state == .loading
  }

  /// A player state is from when it arrived; the position advances by itself while playing.
  private func position(of player: PlayerState) -> Double {
    let base = Double(player.positionMs)
    guard player.state == .playing else { return base }
    let at = base + max(0, Date().timeIntervalSince(receivedAt) * 1000 - Double(player.startsInMs)) * Double(player.speed)
    return player.durationMs > 0 ? min(at, Double(player.durationMs)) : at
  }

  private func emitPlayer() {
    guard let player, var value = plain(player) as? [String: Any] else { return }
    value["positionMs"] = position(of: player)
    // Lets JavaScript advance the position by itself between two events.
    value["at"] = Date().timeIntervalSince1970 * 1000
    emit("player", value)
  }

  private func receive(_ now: PlayerState) {
    lock.withLock {
      player = now
      receivedAt = Date()
      emitPlayer()
    }
    DispatchQueue.main.async { self.onPlayback?() }
  }

  /// Shows the outcome of a command at once. The core always answers with the real one.
  private func expect(_ outcome: (inout PlayerState, Double) -> Bool) {
    guard var (now, position) = playback, outcome(&now, position) else { return }
    now.startsInMs = 0
    receive(now)
  }

  func togglePlay() { isActive ? pause() : play() }

  func play() {
    expect { now, _ in
      guard now.state == .paused else { return false }
      now.state = .playing
      return true
    }
    core.play()
  }

  func pause() {
    if isActive {
      expect { now, position in
        now.state = .paused
        now.positionMs = UInt64(position)
        return true
      }
    }
    core.pause()
  }

  func seek(_ ms: Double) {
    let to = UInt64(max(0, ms))
    expect { now, _ in
      now.positionMs = to
      return true
    }
    core.seek(positionMs: to)
  }

  func cycleRepeatMode() {
    switch playback?.player.repeatMode {
    case .all: core.setRepeatMode(mode: .one)
    case .one: core.setRepeatMode(mode: .shuffle)
    default: core.setRepeatMode(mode: .all)
    }
  }

  func readCacheSize(_ done: @escaping (UInt64) -> Void) { core.readCacheSize(listener: Answer(done)) }
  func readFileDetails(_ id: String, _ done: @escaping (FileDetails?) -> Void) { core.readFileDetails(trackId: id, listener: Answer(done)) }

  // MARK: - CoreListener

  func onPlayer(player: PlayerState) { receive(player) }

  func onPage(page: PageState) {
    let sent = plain(page)
    lock.withLock {
      pages.removeAll { $0.route == page.route }
      pages.append((page.route, sent))
      if pages.count > 12 { pages.removeFirst() }
      emit("pages", [sent])
    }
  }

  func onHome(home: HomeState) { set("home", plain(home)) }
  func onLiked(ids: [String]) { set("liked", ids) }
  func onCharts(charts: ChartsState) { set("charts", plain(charts)) }
  func onSearch(search: SearchState) { set("search", plain(search)) }
  func onSuggestions(keyword: String, items: [String]) { set("suggestions", ["keyword": keyword, "items": items] as [String: Any]) }
  func onQueue(tracks: [TrackItem], index: UInt32) { set("queue", ["tracks": plain(tracks), "index": Double(index)]) }
  func onChapters(chapters: [ChapterItem]) { set("chapters", plain(chapters)) }
  func onComments(comments: CommentsState) { set("comments", plain(comments)) }
  func onSettings(settings: SettingsState) { set("settings", plain(settings)) }
  func onLocal(local: LocalState) { set("local", plain(local)) }
  func onUpdate(update: UpdateState) { set("update", plain(update)) }
  func onPlugins(plugins: PluginsState) { set("plugins", plain(plugins)) }

  func onLibrary(library: LibraryState) {
    lock.withLock {
      var all = states["libraries"] as? [String: Any] ?? [:]
      all[library.provider] = plain(library)
      set("libraries", all)
    }
  }

  func onLyrics(lyrics: LyricsState) {
    set("lyricOffset", Double(lyrics.offsetMs))
    set("lyrics", plain(lyrics.lines))
    // Unknown while they load.
    if case .loading = lyrics.status { set("hasLyrics", NSNull()) } else { set("hasLyrics", !lyrics.lines.isEmpty) }
  }

  func onAccounts(accounts: [AccountItem], source: String) {
    set("accounts", plain(accounts))
    set("source", accounts.contains { $0.provider == source } ? source : NSNull())
  }

  func onLogin(state: LoginState) {
    if case let .failed(error, _) = state { onMessage(text: error, isError: true) }
  }

  func onMessage(text: String, isError: Bool) {
    lock.withLock { send?("message", ["text": text, "isError": isError]) }
  }
}
