import Darwin
import Foundation

struct NativeFailure: LocalizedError, Sendable {
  let message: String
  var errorDescription: String? { message }
}

@MainActor
protocol NativeCalling {
  func call(
    _ request: JSON,
    completion: @escaping @MainActor @Sendable (Result<JSON, NativeFailure>) -> Void)
}

final class NativeClient: NativeCalling {
  init() {
    // Swift does not run Rust's process startup, which ignores SIGPIPE. Keep a
    // closed provider pipe as an I/O error instead of terminating the whole app.
    signal(SIGPIPE, SIG_IGN)
  }
  // Only this serial queue enters the Rust host; neither SQLite nor shutdown
  // blocks AppKit's main run loop. There is no subprocess or network bridge.
  private let queue = DispatchQueue(label: "com.getsitta.desktop.core", qos: .userInitiated)
  func call(
    _ request: JSON,
    completion: @escaping @MainActor @Sendable (Result<JSON, NativeFailure>) -> Void
  ) {
    queue.async {
      let result: Result<JSON, NativeFailure>
      do {
        let encoded = try JSONEncoder().encode(request)
        let input = String(decoding: encoded, as: UTF8.self)
        let response: JSON = try input.withCString { pointer in
          guard let output = sitta_desktop_request(pointer) else {
            throw NativeFailure(message: "앱 실행기가 응답하지 않았습니다")
          }
          defer { sitta_desktop_free(output) }
          return try JSONDecoder().decode(JSON.self, from: Data(String(cString: output).utf8))
        }
        guard response["ok"].flag else { throw NativeFailure(message: response["error"].text) }
        result = .success(response["data"])
      } catch { result = .failure(NativeFailure(message: error.localizedDescription)) }
      DispatchQueue.main.async { completion(result) }
    }
  }
}
