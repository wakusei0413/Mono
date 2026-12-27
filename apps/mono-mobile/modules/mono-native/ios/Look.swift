import Foundation

/// The counterpart of `Language.kt`.
enum Language {
  static var chosen: String { UserDefaults.standard.string(forKey: "language") ?? "auto" }
  static func choose(_ key: String) { UserDefaults.standard.set(key, forKey: "language") }
  static var locale: Locale {
    Locale(identifier: chosen == "auto" ? Locale.preferredLanguages.first ?? "en" : chosen)
  }
  static var isChinese: Bool { locale.identifier.hasPrefix("zh") }
}

/// What JavaScript needs to draw in Mono's colors, by day and by night: the counterpart of `rn/Look.kt`.
enum Look {
  private static let tokens: [String: Any] = Assets.read("tokens.json")
    .flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: Any] } ?? [:]

  static func now() -> [String: Any] {
    [
      "appearance": UserDefaults.standard.string(forKey: "appearance") ?? "System",
      "wallpaper": false,
      "wallpaperSupported": false,
      "light": palette(dark: false),
      "dark": palette(dark: true),
    ]
  }

  static func choose(_ appearance: String) { UserDefaults.standard.set(appearance, forKey: "appearance") }

  private static func palette(dark: Bool) -> [String: Any] {
    let surface = tokens[dark ? "dark_surface" : "light_surface"] as? [String: Any] ?? [:]
    let radius = tokens["radius"] as? [String: Any] ?? [:]
    func color(_ key: String) -> String { surface[key] as? String ?? "#ff00ff" }
    let accent = (tokens["brand"] as? [String: Any])?["accent"] as? String ?? "#ff00ff"
    return [
      "dark": dark,
      "heart": accent,
      "accent": accent,
      "onAccent": "#ffffff",
      "chosen": color("foreground"),
      "onChosen": color("canvas"),
      "indicator": color("surface"),
      "onIndicator": color("foreground"),
      "canvas": color("canvas"),
      "elevated": color("elevated"),
      "surface": color("surface"),
      "border": color("border"),
      "foreground": color("foreground"),
      "muted": color("muted_foreground"),
      "controlRadius": radius["control_px"] ?? 8,
      "coverRadius": radius["cover_px"] ?? 10,
    ]
  }
}
