import AppKit
import WebKit

// The web screens: one WKWebView for the app's whole life, drawing every screen
// from apps/web (bundled into Contents/Resources/Web). The page owns screen
// state and reads the core through the "core" message handler; this class only
// relays those requests, forwards change notifications and does what needs
// macOS. Until the web screens match the native ones, they are opt-in:
//
//   defaults write io.github.bremenapp.desktop WebUI -bool YES
//
// or BREMEN_WEB_UI=1 for one launch. BREMEN_WEB_ROOT=<folder> serves the page
// from a build folder such as target/web instead of the app bundle.
enum WebUI {
  static let enabled: Bool = {
    if let value = ProcessInfo.processInfo.environment["BREMEN_WEB_UI"] { return value == "1" }
    return UserDefaults.standard.bool(forKey: "WebUI")
  }()
  // The page's origin. Only frames from it may talk to the shell.
  static let scheme = "bremen-app"
  static let host = "app"
  static var root: URL {
    if let path = ProcessInfo.processInfo.environment["BREMEN_WEB_ROOT"] { return URL(fileURLWithPath: path) }
    return Bundle.main.resourceURL!.appendingPathComponent("Web", isDirectory: true)
  }
  // Model output is untrusted: nothing loads from the network, only the bundled
  // script runs, and file previews load in sandboxed frames.
  static let policy = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self'; connect-src 'none'; frame-src bremen-preview:; base-uri 'none'; form-action 'none'"
}

// Messages are held weakly so the content controller does not keep the shell alive.
private final class MessageProxy: NSObject, WKScriptMessageHandlerWithReply {
  weak var target: WebShell?
  init(_ target: WebShell) { self.target = target }
  func userContentController(
    _ controller: WKUserContentController, didReceive message: WKScriptMessage,
    replyHandler: @escaping @MainActor @Sendable (Any?, String?) -> Void
  ) {
    MainActor.assumeIsolated {
      guard let target else { return replyHandler(nil, "The window closed") }
      target.receive(message, reply: replyHandler)
    }
  }
}

// The app menu's Find commands reach the page's own find bar, and the page's
// empty title bar areas move the window as the native title bar does.
final class AppWebView: WKWebView {
  weak var shell: WebShell?
  // Page rectangles in view coordinates (top-left origin), sent by the page.
  var dragRegions: [CGRect] = []
  var dragExclusions: [CGRect] = []
  private var firstClick: TimeInterval?
  override func mouseDown(with event: NSEvent) {
    var point = convert(event.locationInWindow, from: nil)
    if !isFlipped { point.y = bounds.height - point.y }
    guard let window, dragRegions.contains(where: { $0.contains(point) }),
      !dragExclusions.contains(where: { $0.contains(point) })
    else { return super.mouseDown(with: event) }
    let doubleClick = event.clickCount == 2
      && firstClick.map { event.timestamp - $0 <= NSEvent.doubleClickInterval } == true
    firstClick = event.clickCount == 1 ? event.timestamp : nil
    if doubleClick {
      switch UserDefaults.standard.string(forKey: "AppleActionOnDoubleClick") {
      case "Minimize": window.miniaturize(nil)
      case "None": break
      default: window.performZoom(nil)
      }
    } else {
      window.performDrag(with: event)
    }
  }
  @objc func performFindPanelAction(_ sender: Any?) {
    let tag = (sender as? NSMenuItem)?.tag ?? NSTextFinder.Action.showFindInterface.rawValue
    let action = switch NSTextFinder.Action(rawValue: tag) {
    case .nextMatch: "next"
    case .previousMatch: "previous"
    case .setSearchString: "selection"
    default: "show"
    }
    shell?.event("find", action)
  }
  override func validateUserInterfaceItem(_ item: any NSValidatedUserInterfaceItem) -> Bool {
    item.action == #selector(performFindPanelAction(_:)) ? true : super.validateUserInterfaceItem(item)
  }
}

@MainActor final class WebShell: NSObject, WKNavigationDelegate, WKUIDelegate {
  let view: AppWebView
  private let native = NativeClient()
  private var ready = false
  private var whenReady: [() -> Void] = []
  private var pendingScopes: UInt32 = 0
  private var activity: NSObjectProtocol?
  var closeWindow: () -> Void = {}
  // Set by the page's quit read; the shell admits no new menu commands meanwhile.
  private(set) var closing = false
  private(set) var error: String?

  override init() {
    let configuration = WKWebViewConfiguration()
    configuration.websiteDataStore = .nonPersistent()
    configuration.setURLSchemeHandler(AppScheme(), forURLScheme: WebUI.scheme)
    view = AppWebView(frame: .zero, configuration: configuration)
    super.init()
    let proxy = MessageProxy(self)
    for name in ["core", "shell"] {
      configuration.userContentController.addScriptMessageHandler(proxy, contentWorld: .page, name: name)
    }
    view.shell = self
    view.navigationDelegate = self
    view.uiDelegate = self
    view.allowsBackForwardNavigationGestures = false
    view.allowsMagnification = false
    // The page draws its own paper; nothing white shows before the first frame.
    view.setValue(false, forKey: "drawsBackground")
    view.underPageBackgroundColor = .clear
    if ProcessInfo.processInfo.environment["BREMEN_WEB_INSPECT"] == "1" { view.isInspectable = true }
    view.load(URLRequest(url: URL(string: "\(WebUI.scheme)://\(WebUI.host)/index.html")!))
    // Rust may call from any writer thread; scopes are merged into one page call
    // per run loop pass.
    native.setChangeHandler { [weak self] hints in self?.changed(hints.rawValue) }
  }

  // Runs once the page drew its first frame (or at once if it has).
  func onReady(_ work: @escaping () -> Void) {
    if ready { work() } else { whenReady.append(work) }
  }

  private func changed(_ scopes: UInt32) {
    let first = pendingScopes == 0
    pendingScopes |= scopes
    guard first else { return }
    DispatchQueue.main.async { [weak self] in
      guard let self else { return }
      let scopes = self.pendingScopes
      self.pendingScopes = 0
      self.event("changed", scopes)
    }
  }

  // Calls window.bremen.<name>(argument) on the page, if the page set it.
  func event(_ name: String, _ argument: Any) {
    guard ready else { return }
    view.callAsyncJavaScript(
      "window.bremen?.[name]?.(argument)", arguments: ["name": name, "argument": argument], in: nil, in: .page)
  }
  // Calls an async page function and returns its result.
  private func ask(_ name: String, _ argument: Any? = nil) async throws -> Any? {
    try await view.callAsyncJavaScript(
      "return await window.bremen[name](argument)", arguments: ["name": name, "argument": argument ?? NSNull()],
      contentWorld: .page)
  }

  fileprivate func receive(_ message: WKScriptMessage, reply: @escaping @MainActor @Sendable (Any?, String?) -> Void) {
    // Only the page itself may drive the core; a preview frame never can.
    guard message.frameInfo.isMainFrame, message.frameInfo.securityOrigin.protocol == WebUI.scheme else {
      return reply(nil, "Not allowed")
    }
    switch message.name {
    case "core":
      guard let request = message.body as? String else { return reply(nil, "Expected a JSON string") }
      native.callRaw(request) { reply($0, nil) }
    default:
      guard let body = message.body as? [String: Any], let kind = body["kind"] as? String else {
        return reply(nil, "Expected a message kind")
      }
      reply(handle(kind, body), nil)
    }
  }

  private func handle(_ kind: String, _ body: [String: Any]) -> Any? {
    switch kind {
    case "bootstrap":
      return ["dataDirectory": Self.dataDirectory.path, "productName": Product.name]
    case "ready":
      guard !ready else { return nil }
      ready = true
      let work = whenReady
      whenReady = []
      work.forEach { $0() }
    case "status":
      // The Dock badge counts tasks waiting for the user; running work keeps the Mac awake.
      let badge = body["badge"] as? Int ?? 0
      NSApp.dockTile.badgeLabel = badge > 0 ? String(badge) : nil
      let working = body["active"] as? Bool ?? false
      if working && activity == nil {
        activity = ProcessInfo.processInfo.beginActivity(
          options: [.idleSystemSleepDisabled], reason: "\(Product.name) tasks are running")
      } else if !working, let activity {
        ProcessInfo.processInfo.endActivity(activity)
        self.activity = nil
      }
    case "openURL":
      // Links from the page open in the browser; nothing else is opened from text.
      if let text = body["url"] as? String, let url = URL(string: text), ["http", "https"].contains(url.scheme) {
        NSWorkspace.shared.open(url)
      }
    case "copy":
      if let text = body["text"] as? String {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
      }
    case "closeWindow": closeWindow()
    case "dragRegions":
      func rects(_ key: String) -> [CGRect] {
        (body[key] as? [[Double]] ?? []).compactMap { $0.count == 4 ? CGRect(x: $0[0], y: $0[1], width: $0[2], height: $0[3]) : nil }
      }
      view.dragRegions = rects("regions")
      view.dragExclusions = rects("exclusions")
    case "log":
      if ProcessInfo.processInfo.environment["BREMEN_WEB_LOG"] == "1" { NSLog("web: %@", "\(body["text"] ?? "")") }
    default: break
    }
    return nil
  }

  static var dataDirectory: URL {
    if let value = ProcessInfo.processInfo.environment["DESKTOP_APP_DATA"] {
      return URL(fileURLWithPath: value, isDirectory: true)
    }
    return FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
      .appendingPathComponent(Product.storageID, isDirectory: true)
  }

  // MARK: Window and app lifecycle

  func visibility(visible: Bool, active: Bool) {
    event("visibility", ["visible": visible, "active": active])
  }

  // Freezes new work in the page and reads what is running. If the page cannot
  // answer, the shell reads the core itself so Quit still works.
  func checkShutdown(completion: @escaping @MainActor @Sendable (Result<ShutdownStatus, NativeFailure>) -> Void) {
    closing = true
    Task {
      let text: String
      do {
        text = try await ask("checkShutdown") as? String ?? ""
      } catch {
        native.call(NativeRequests.CheckShutdown()) { [weak self] result in
          if case .failure = result { self?.closing = false }
          completion(result)
        }
        return
      }
      do {
        completion(.success(try JSONDecoder().decode(ShutdownStatus.self, from: Data(text.utf8))))
      } catch {
        closing = false
        completion(.failure(NativeFailure(message: "The app received an invalid response.", invalidResponse: true)))
      }
    }
  }
  func cancelShutdownCheck() {
    closing = false
    event("cancelShutdownCheck", NSNull())
  }
  func shutdown(completion: @escaping @MainActor @Sendable (Bool) -> Void) {
    closing = true
    native.setChangeHandler(nil)
    Task {
      let result: Any?
      do {
        result = try await ask("shutdown")
      } catch {
        native.call(NativeRequests.Shutdown()) { [weak self] result in
          switch result {
          case .success: completion(true)
          case .failure(let failure):
            self?.error = failure.message
            completion(false)
          }
        }
        return
      }
      if let message = result as? String {
        error = message
        completion(false)
      } else {
        completion(true)
      }
    }
  }

  // A dialog drawn by the page. Resolves with the chosen button's id.
  struct DialogButton {
    enum Kind: String { case primary, secondary, destructive }
    enum Role: String { case `default`, cancel }
    let id: String
    let label: String
    let kind: Kind
    var role: Role? = nil
  }
  func dialog(title: String, message: String, buttons: [DialogButton]) async -> String {
    let spec: [String: Any] = [
      "title": title, "message": message,
      "buttons": buttons.map { button -> [String: Any] in
        var value: [String: Any] = ["id": button.id, "label": button.label, "kind": button.kind.rawValue]
        if let role = button.role { value["role"] = role.rawValue }
        return value
      },
    ]
    let cancel = buttons.first { $0.role == .cancel }?.id ?? ""
    return (try? await ask("dialog", spec) as? String) ?? cancel
  }

  // MARK: Navigation

  // Only the page itself loads in the window. Links open in the browser.
  func webView(
    _ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
    decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void
  ) {
    let url = action.request.url
    if url?.scheme == WebUI.scheme, url?.host == WebUI.host, action.targetFrame?.isMainFrame == true,
      action.navigationType != .linkActivated {
      return decisionHandler(.allow)
    }
    if let url, ["http", "https"].contains(url.scheme), action.navigationType == .linkActivated {
      NSWorkspace.shared.open(url)
    }
    decisionHandler(action.targetFrame?.isMainFrame == false && url?.scheme == "bremen-preview" ? .allow : .cancel)
  }
  // A crashed content process reloads the page; screen state is read again from the core.
  func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
    ready = false
    webView.reload()
  }
}

// Serves the bundled page. Nothing outside the page folder is reachable.
private final class AppScheme: NSObject, WKURLSchemeHandler {
  private static let types = [
    "html": "text/html", "js": "text/javascript", "css": "text/css", "ttf": "font/ttf", "svg": "image/svg+xml",
    "png": "image/png", "txt": "text/plain", "json": "application/json",
  ]
  func webView(_ webView: WKWebView, start task: any WKURLSchemeTask) {
    let root = WebUI.root.standardizedFileURL
    let path = task.request.url?.path ?? "/"
    let file = root.appendingPathComponent(path == "/" ? "index.html" : String(path.dropFirst())).standardizedFileURL
    guard task.request.url?.host == WebUI.host, file.path.hasPrefix(root.path + "/"),
      let data = try? Data(contentsOf: file)
    else {
      task.didFailWithError(URLError(.fileDoesNotExist))
      return
    }
    let headers = [
      "Content-Type": Self.types[file.pathExtension] ?? "application/octet-stream",
      "Content-Security-Policy": WebUI.policy,
      "Cache-Control": "no-store",
    ]
    task.didReceive(HTTPURLResponse(url: task.request.url!, statusCode: 200, httpVersion: "HTTP/1.1", headerFields: headers)!)
    task.didReceive(data)
    task.didFinish()
  }
  func webView(_ webView: WKWebView, stop task: any WKURLSchemeTask) {}
}
