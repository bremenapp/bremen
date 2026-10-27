import CDesktopHost
import Foundation

// The host embeds product.json, also read by the packaging script. These
// installation IDs stay fixed when the display name or repository URL changes.
nonisolated enum Product {
  private struct Metadata: Decodable, Sendable {
    let display_name: String
    let storage_id: String
  }
  private static let metadata: Metadata = {
    let data = Data(String(cString: app_desktop_product()).utf8)
    guard let value = try? JSONDecoder().decode(Metadata.self, from: data) else {
      preconditionFailure("The embedded product metadata must match the native contract")
    }
    return value
  }()
  static let name = metadata.display_name
  static let storageID = metadata.storage_id
  static let paneItemType = metadata.storage_id + ".pane-item"
}
