import AVFoundation
import MediaPlayer
import UIKit

/// The lock screen, headset buttons, calls and unplugged headphones: what `PlaybackService.kt`,
/// `SessionPlayer.kt` and `AudioFocus.kt` do on Android. Main thread only.
final class NowPlaying {
  static let shared = NowPlaying()

  private var mono: MonoPlayer { .shared }
  private var active = false
  private var resumeAfterInterruption = false
  private var artwork: (url: String, image: MPMediaItemArtwork)?
  private var started = false

  /// Before the core opens its output.
  static func prepareAudio() {
    do {
      try AVAudioSession.sharedInstance().setCategory(.playback, mode: .default, policy: .longFormAudio)
    } catch {
      NSLog("mono: no playback session: %@", error.localizedDescription)
    }
  }

  func start() {
    if started { return }
    started = true
    let commands = MPRemoteCommandCenter.shared()
    func on(_ command: MPRemoteCommand, _ run: @escaping (MonoPlayer) -> Void) {
      command.addTarget { _ in
        run(.shared)
        return .success
      }
    }
    on(commands.playCommand) { $0.play() }
    on(commands.pauseCommand) { $0.pause() }
    on(commands.togglePlayPauseCommand) { $0.togglePlay() }
    on(commands.nextTrackCommand) { $0.core.next() }
    on(commands.previousTrackCommand) { $0.core.previous() }
    commands.changePlaybackPositionCommand.addTarget { event in
      guard let event = event as? MPChangePlaybackPositionCommandEvent else { return .commandFailed }
      MonoPlayer.shared.seek(event.positionTime * 1000)
      return .success
    }
    let center = NotificationCenter.default
    center.addObserver(self, selector: #selector(interrupted), name: AVAudioSession.interruptionNotification, object: nil)
    center.addObserver(self, selector: #selector(routeChanged), name: AVAudioSession.routeChangeNotification, object: nil)
    mono.onPlayback = { [weak self] in self?.refresh() }
    refresh()
  }

  private func refresh() {
    guard let (player, position) = mono.playback, let track = player.track else {
      MPNowPlayingInfoCenter.default().nowPlayingInfo = nil
      return
    }
    if mono.isActive != active {
      active = mono.isActive
      if active {
        resumeAfterInterruption = false
        do { try AVAudioSession.sharedInstance().setActive(true) } catch { NSLog("mono: no audio: %@", error.localizedDescription) }
      }
    }
    var info: [String: Any] = [
      MPMediaItemPropertyTitle: track.name,
      MPMediaItemPropertyArtist: track.artists,
      MPMediaItemPropertyAlbumTitle: track.album,
      MPMediaItemPropertyPlaybackDuration: Double(player.durationMs) / 1000,
      MPNowPlayingInfoPropertyElapsedPlaybackTime: position / 1000,
      MPNowPlayingInfoPropertyPlaybackRate: player.state == .playing ? Double(player.speed) : 0,
    ]
    if let cover = track.coverUrl {
      if artwork?.url == cover { info[MPMediaItemPropertyArtwork] = artwork?.image } else { load(cover) }
    }
    MPNowPlayingInfoCenter.default().nowPlayingInfo = info
  }

  private func load(_ cover: String) {
    guard let url = URL(string: coverUrl(url: cover, px: 800)) else { return }
    URLSession.shared.dataTask(with: url) { data, _, _ in
      guard let image = data.flatMap(UIImage.init(data:)) else { return }
      DispatchQueue.main.async {
        guard self.mono.playback?.player.track?.coverUrl == cover else { return }
        self.artwork = (cover, MPMediaItemArtwork(boundsSize: image.size) { _ in image })
        self.refresh()
      }
    }.resume()
  }

  @objc private func interrupted(_ note: Notification) {
    let info = note.userInfo ?? [:]
    let type = (info[AVAudioSessionInterruptionTypeKey] as? UInt).flatMap(AVAudioSession.InterruptionType.init)
    let options = AVAudioSession.InterruptionOptions(rawValue: info[AVAudioSessionInterruptionOptionKey] as? UInt ?? 0)
    DispatchQueue.main.async {
      if type == .began {
        guard self.mono.isActive else { return }
        self.mono.pause()
        self.resumeAfterInterruption = true
      } else if self.resumeAfterInterruption {
        self.resumeAfterInterruption = false
        if options.contains(.shouldResume) { self.mono.play() }
      }
    }
  }

  @objc private func routeChanged(_ note: Notification) {
    let reason = (note.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt).flatMap(AVAudioSession.RouteChangeReason.init)
    let name = AVAudioSession.sharedInstance().currentRoute.outputs.first?.portName
    DispatchQueue.main.async {
      self.mono.core.setOutputName(name: name)
      if reason == .oldDeviceUnavailable, self.mono.isActive { self.mono.pause() }
    }
  }
}
