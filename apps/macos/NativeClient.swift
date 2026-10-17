import Darwin
import Foundation

private let desktopChanges = Notification.Name("SittaDesktopChanges")
private func desktopDidChange() {
  // Rust may call from any writer thread. Never reenter Rust from its callback.
  DispatchQueue.main.async { NotificationCenter.default.post(name: desktopChanges, object: nil) }
}
private final class NotificationObservation {
  let token: NSObjectProtocol
  init(_ token: NSObjectProtocol) { self.token = token }
  deinit { NotificationCenter.default.removeObserver(token) }
}

@MainActor
protocol NativeCalling {
  func setChangeHandler(_ handler: (@MainActor @Sendable () -> Void)?)
  func call<Request: NativeRequest>(
    _ request: Request,
    completion: @escaping @MainActor @Sendable (Result<Request.Reply, NativeFailure>) -> Void)
}

@MainActor final class NativeClient: NativeCalling {
  private var observation: NotificationObservation?
  func setChangeHandler(_ handler: (@MainActor @Sendable () -> Void)?) {
    observation = nil
    guard let handler else {
      sitta_desktop_observe(nil)
      return
    }
    observation = NotificationObservation(
      NotificationCenter.default.addObserver(forName: desktopChanges, object: nil, queue: .main) {
        _ in
        MainActor.assumeIsolated { handler() }
      })
    sitta_desktop_observe(desktopDidChange)
  }
  init() {
    // Swift does not run Rust's process startup, which ignores SIGPIPE. Keep a
    // closed provider pipe as an I/O error instead of terminating the whole app.
    signal(SIGPIPE, SIG_IGN)
  }
  // Only this serial queue enters the Rust host; neither SQLite nor shutdown
  // blocks AppKit's main run loop. There is no subprocess or network bridge.
  private let queue = DispatchQueue(label: "com.getsitta.desktop.core", qos: .userInitiated)
  func call<Request: NativeRequest>(
    _ request: Request,
    completion: @escaping @MainActor @Sendable (Result<Request.Reply, NativeFailure>) -> Void
  ) {
    queue.async {
      let result: Result<Request.Reply, NativeFailure>
      do {
        let encoded = try JSONEncoder().encode(RequestEnvelope(request: request))
        let input = String(decoding: encoded, as: UTF8.self)
        let response = try input.withCString { pointer in
          guard let output = sitta_desktop_request(pointer) else {
            throw NativeFailure(message: "The app host didn't respond")
          }
          defer { sitta_desktop_free(output) }
          return try NativeResponse<Request.Reply>.decode(Data(String(cString: output).utf8))
        }
        result = .success(response)
      } catch let error as NativeFailure { result = .failure(error) } catch {
        result = .failure(NativeFailure(message: error.localizedDescription))
      }
      DispatchQueue.main.async { completion(result) }
    }
  }
}
