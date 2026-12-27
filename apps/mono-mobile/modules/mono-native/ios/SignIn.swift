import AVFoundation
import UIKit
import VisionKit

/// Takes over an account from Mono on a computer (平台账号 → 同步到手机): the one way to sign in
/// here until `LoginScreen.kt` is a page that both platforms share.
@MainActor
final class SignIn: NSObject, DataScannerViewControllerDelegate {
  private static var current: SignIn?
  private let host: UIViewController
  private var scanner: DataScannerViewController?

  private init(host: UIViewController) { self.host = host }

  private static func text(_ zh: String, _ en: String) -> String { Language.isChinese ? zh : en }

  static func start(from host: UIViewController) {
    let session = SignIn(host: host)
    current = session
    let sheet = UIAlertController(
      title: text("从电脑同步账号", "Sync the account from your computer"),
      message: text("在电脑版 Mono 打开“平台账号 → 同步到手机”，然后扫码。", "Open Accounts → Sync to phone in Mono on your computer, then scan the code."),
      preferredStyle: .alert
    )
    sheet.addAction(UIAlertAction(title: text("扫码", "Scan"), style: .default) { _ in session.scan() })
    sheet.addAction(UIAlertAction(title: text("粘贴", "Paste"), style: .default) { _ in session.take(UIPasteboard.general.string ?? "") })
    sheet.addAction(UIAlertAction(title: text("取消", "Cancel"), style: .cancel))
    host.present(sheet, animated: true)
  }

  /// False when the text is something else.
  @discardableResult
  private func take(_ payload: String) -> Bool {
    let taken = MonoPlayer.shared.core.importAccount(payload: payload)
    if !taken { MonoPlayer.shared.onMessage(text: Self.text("这不是 Mono 的同步码", "This is not a sync code of Mono"), isError: true) }
    return taken
  }

  private func scan() {
    AVCaptureDevice.requestAccess(for: .video) { allowed in
      Task { @MainActor in
        guard allowed, DataScannerViewController.isSupported, DataScannerViewController.isAvailable else {
          MonoPlayer.shared.onMessage(text: Self.text("无法使用相机扫码，请改用粘贴", "The camera cannot scan here; paste the code instead"), isError: true)
          return
        }
        let scanner = DataScannerViewController(recognizedDataTypes: [.barcode(symbologies: [.qr])], isHighlightingEnabled: true)
        scanner.delegate = self
        self.scanner = scanner
        self.host.present(scanner, animated: true) { try? scanner.startScanning() }
      }
    }
  }

  func dataScanner(_ dataScanner: DataScannerViewController, didAdd addedItems: [RecognizedItem], allItems: [RecognizedItem]) {
    for case let .barcode(code) in addedItems {
      guard let payload = code.payloadStringValue, scanner != nil else { continue }
      scanner = nil
      dataScanner.stopScanning()
      dataScanner.dismiss(animated: true)
      take(payload)
      return
    }
  }
}
