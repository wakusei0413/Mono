import ExpoModulesCore
import UIKit

struct TabBarItem: Record {
  @Field var symbol: String = ""
  @Field var chosen: String = ""
  @Field var label: String = ""
}

/// The system's tab bar on its own: the pages above it are React Native's.
final class TabBarView: ExpoView, UITabBarDelegate {
  let onSelect = EventDispatcher()
  private let bar = UITabBar()

  required init(appContext: AppContext? = nil) {
    super.init(appContext: appContext)
    bar.delegate = self
    addSubview(bar)
  }

  func show(_ tabs: [TabBarItem]) {
    bar.items = tabs.enumerated().map { at, tab in
      let item = UITabBarItem(title: tab.label, image: UIImage(systemName: tab.symbol), selectedImage: UIImage(systemName: tab.chosen))
      item.tag = at
      return item
    }
    mark()
  }

  var selected = 0 {
    didSet { mark() }
  }

  private func mark() {
    guard let items = bar.items, items.indices.contains(selected) else { return }
    bar.selectedItem = items[selected]
  }

  func color(_ tint: UIColor) { bar.tintColor = tint }

  override func layoutSubviews() {
    super.layoutSubviews()
    bar.frame = bounds
  }

  func tabBar(_ tabBar: UITabBar, didSelect item: UITabBarItem) {
    onSelect(["at": item.tag])
  }
}
