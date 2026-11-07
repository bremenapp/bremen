import SwiftUI
import WebKit

// A file from the task's workspace as the user will see it, not as a diff: an
// image, a page, Markdown or a patch. A role's draft reaches the user here, on
// the question sheet and in Changes, so the role never needs to publish it
// anywhere else.
enum PreviewKind {
  case image, page, markdown, patch, none
  static func of(_ path: String) -> PreviewKind {
    switch (path as NSString).pathExtension.lowercased() {
    case "png", "jpg", "jpeg", "gif", "webp", "heic", "tiff", "tif", "bmp": .image
    case "html", "htm", "svg": .page
    case "md", "markdown": .markdown
    case "patch", "diff": .patch
    default: .none
    }
  }
}

struct FilePreview: View {
  // The workspace, and the file as the role named it, relative to the workspace.
  let root: String
  let path: String
  // Both resolved the same way: WebKit reads a file only inside the folder it
  // was given, and a standardized /tmp path is outside a /private/tmp folder.
  private var folder: URL { URL(fileURLWithPath: root, isDirectory: true).resolvingSymlinksInPath() }
  private var url: URL { folder.appending(path: path).resolvingSymlinksInPath() }
  var body: some View {
    switch PreviewKind.of(path) {
    case .image:
      if let image = NSImage(contentsOf: url), image.size.width > 0, image.size.height > 0 {
        Image(nsImage: image).resizable().scaledToFit().frame(maxWidth: .infinity, maxHeight: .infinity)
          .accessibilityLabel((path as NSString).lastPathComponent)
      } else {
        missing
      }
    case .page:
      PageView(url: url, root: folder)
    case .markdown:
      if let text = try? String(contentsOf: url, encoding: .utf8) {
        ScrollView {
          Text(
            (try? AttributedString(
              markdown: text, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace)))
              ?? AttributedString(text)
          )
          .font(Typeface.text(14)).foregroundStyle(Palette.ink).textSelection(.enabled)
          .frame(maxWidth: .infinity, alignment: .leading).padding(14)
        }
      } else {
        missing
      }
    case .patch:
      if let text = try? String(contentsOf: url, encoding: .utf8) {
        ScrollView([.vertical, .horizontal]) { DiffView(patch: text).padding(.vertical, 8) }
      } else {
        missing
      }
    case .none:
      missing
    }
  }
  private var missing: some View {
    Text("No preview. The file is missing or not an image, page, Markdown or patch.")
      .font(Typeface.text(12)).foregroundStyle(Palette.fog).padding(14)
      .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
  }
}

// A draft on the question sheet. Product decision: after the question and choices
// have room, it grows to 260pt. Only a shortage shrinks it, down to 40pt for Open
// and its padding. Open shows the full file in the Mac's own app.
struct DraftPreview: View {
  let root: String
  let path: String
  private var url: URL { URL(fileURLWithPath: root, isDirectory: true).appending(path: path) }
  var body: some View {
    FilePreview(root: root, path: path)
      .frame(maxWidth: .infinity).frame(minHeight: 40, idealHeight: 260, maxHeight: 260)
      .background(Palette.paper)
      .clipShape(RoundedRectangle(cornerRadius: 8))
      .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Palette.rule))
      .overlay(alignment: .topTrailing) {
        // On its own card, so it reads over whatever the page puts in that corner.
        Button {
          NSWorkspace.shared.open(url)
        } label: {
          Text("Open").font(Typeface.text(12, .medium)).foregroundStyle(Palette.ink)
            .padding(.horizontal, 9).frame(height: 24)
            .background(RoundedRectangle(cornerRadius: 6).fill(Palette.card))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Palette.rule))
        }
        .buttonStyle(.tactile(.row, radius: 6)).padding(8)
        .accessibilityLabel("Open \((path as NSString).lastPathComponent)")
      }
      .animation(Motion.ease, value: path)
  }
}

// A page from the workspace, scaled so its full width fits the preview. Links
// stay put: the preview shows one file, and Open gives the full page.
private struct PageView: NSViewRepresentable {
  let url: URL
  let root: URL
  func makeCoordinator() -> Coordinator { Coordinator(root: root) }
  func makeNSView(context: Context) -> FittingWebView {
    let configuration = WKWebViewConfiguration()
    configuration.websiteDataStore = .nonPersistent()
    let view = FittingWebView(frame: .zero, configuration: configuration)
    view.navigationDelegate = context.coordinator
    view.allowsBackForwardNavigationGestures = false
    view.allowsMagnification = false
    return view
  }
  func updateNSView(_ view: FittingWebView, context: Context) {
    guard context.coordinator.loaded != url else { return }
    context.coordinator.loaded = url
    view.contentWidth = nil
    view.loadFileURL(url, allowingReadAccessTo: root)
  }
  final class Coordinator: NSObject, WKNavigationDelegate {
    let root: URL
    var loaded: URL?
    init(root: URL) { self.root = root }
    func webView(
      _ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
      decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void
    ) {
      let inside = action.request.url?.isFileURL == true
        && action.request.url?.resolvingSymlinksInPath().path.hasPrefix(root.resolvingSymlinksInPath().path) == true
      decisionHandler(action.navigationType == .other && inside ? .allow : .cancel)
    }
    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
      webView.evaluateJavaScript("document.documentElement.scrollWidth") { width, _ in
        guard let view = webView as? FittingWebView, let width = width as? Double, width > 0 else { return }
        view.contentWidth = width
        view.fit()
      }
    }
  }
}

// The page's own width is known once it has loaded; the view's width only once
// it is laid out. Either can come first, so the zoom follows both.
private final class FittingWebView: WKWebView {
  // Product decision: a page lays out at 1200 CSS px, a desktop browser's width,
  // or wider when it asks for more, then shrinks to the preview. A narrow
  // preview otherwise shows a responsive page as its phone layout.
  static let layoutWidth = 1200.0
  var contentWidth: Double?
  override func layout() {
    super.layout()
    fit()
  }
  func fit() {
    guard let contentWidth, contentWidth > 0, bounds.width > 0 else { return }
    let scale = bounds.width / max(contentWidth, Self.layoutWidth)
    pageZoom = scale < 1 ? scale : 1
  }
}
