import Foundation

// The counterpart of `rn/Bridge.kt`.

/// Enums whose variants carry data: they get a `type`. All others become their name in capitals.
protocol Variant {}
extension PageRoute: Variant {}
extension LoadStatus: Variant {}
extension TrendItem: Variant {}
extension ExclusiveState: Variant {}
extension PluginSearch: Variant {}
extension UpdateStatus: Variant {}

/// Any record of the core as plain dictionaries and arrays, so that a new field in Rust
/// reaches JavaScript without code here.
func plain(_ value: Any) -> Any {
  switch value {
  case let value as String: return value
  case let value as Bool: return value
  case let value as Double: return value
  case let value as Float: return Double(value)
  case let value as any BinaryInteger: return Double(value)
  default: break
  }
  let mirror = Mirror(reflecting: value)
  switch mirror.displayStyle {
  case .optional: return mirror.children.first.map { plain($0.value) } ?? NSNull()
  case .collection, .set: return mirror.children.map { plain($0.value) }
  case .enum: return variant(value, mirror)
  default: return fields(mirror)
  }
}

private func fields(_ mirror: Mirror) -> [String: Any] {
  var out: [String: Any] = [:]
  for (name, value) in mirror.children {
    if let name { out[name] = plain(value) }
  }
  return out
}

private func variant(_ value: Any, _ mirror: Mirror) -> Any {
  let payload = mirror.children.first
  let name = payload?.label ?? String(describing: value)
  // `hiRes` is `HI_RES` in Kotlin, whose names JavaScript knows.
  guard value is Variant else {
    return name.reduce(into: "") { out, c in out += (c.isUppercase ? "_" : "") + c.uppercased() }
  }
  // The payload is a tuple with the names of its fields, even of a single one.
  var out = payload.map { fields(Mirror(reflecting: $0.value)) } ?? [:]
  out["type"] = name.prefix(1).uppercased() + name.dropFirst()
  return out
}

struct BadArgument: LocalizedError {
  let what: String
  var errorDescription: String? { what }
}

/// What JavaScript sent with a command.
struct Arguments {
  private let all: [Any]

  init(json: String) throws {
    all = try JSONSerialization.jsonObject(with: Data(json.utf8)) as? [Any] ?? []
  }

  private func get<T>(_ at: Int, _ type: T.Type = T.self) throws -> T {
    guard all.indices.contains(at), let value = all[at] as? T else { throw BadArgument(what: "Argument \(at) is no \(T.self)") }
    return value
  }

  func has(_ at: Int) -> Bool { all.indices.contains(at) && !(all[at] is NSNull) }
  func text(_ at: Int) throws -> String { try get(at) }
  func textIfAny(_ at: Int) throws -> String? { has(at) ? try text(at) : nil }
  func texts(_ at: Int) throws -> [String] { try get(at) }
  func on(_ at: Int) throws -> Bool { try get(at) }
  func number(_ at: Int) throws -> Double { try get(at, NSNumber.self).doubleValue }
  func float(_ at: Int) throws -> Float { Float(try number(at)) }
  func index(_ at: Int) throws -> UInt32 { UInt32(clamping: Int64(try number(at))) }
  func indices(_ at: Int) throws -> [UInt32] { try get(at, [NSNumber].self).map(\.uint32Value) }
  func route(_ at: Int) throws -> PageRoute { try pageRoute(get(at)) }
  func track(_ at: Int) throws -> TrackItem { trackItem(try get(at)) }
  func trackIfAny(_ at: Int) throws -> TrackItem? { has(at) ? try track(at) : nil }
  func tracks(_ at: Int) throws -> [TrackItem] { try get(at, [[String: Any]].self).map(trackItem) }
}

private func pageRoute(_ from: [String: Any]) throws -> PageRoute {
  func text(_ key: String) -> String { from[key] as? String ?? "" }
  switch text("type") {
  case "Home": return .home
  case "Daily": return .daily(provider: text("provider"))
  case "Radio": return .radio(provider: text("provider"))
  case "Liked": return .liked(provider: text("provider"))
  case "Recent": return .recent
  case "Charts": return .charts
  case "Library": return .library
  case "Playlist": return .playlist(provider: text("provider"), id: text("id"))
  case "Album": return .album(provider: text("provider"), id: text("id"))
  case "Artist": return .artist(provider: text("provider"), id: text("id"))
  case "Chart": return .chart(provider: text("provider"), id: text("id"))
  case "Hybrid": return .hybrid(id: text("id"))
  case "Search": return .search(keyword: text("keyword"))
  default: throw BadArgument(what: "Unknown route \(text("type"))")
  }
}

private func trackItem(_ from: [String: Any]) -> TrackItem {
  func text(_ key: String) -> String { from[key] as? String ?? "" }
  let artists = from["artistList"] as? [[String: Any]] ?? []
  return TrackItem(
    provider: text("provider"),
    id: text("id"),
    name: text("name"),
    alias: from["alias"] as? String,
    artists: text("artists"),
    artistList: artists.map { ArtistItem(id: $0["id"] as? String ?? "", name: $0["name"] as? String ?? "") },
    album: text("album"),
    albumId: text("albumId"),
    coverUrl: from["coverUrl"] as? String,
    durationMs: (from["durationMs"] as? NSNumber)?.uint64Value ?? 0,
    vip: from["vip"] as? Bool ?? false,
    likeKey: text("likeKey")
  )
}
