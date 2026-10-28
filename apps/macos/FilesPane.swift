import AppKit
import Quartz
import SwiftUI
import UniformTypeIdentifiers
import WebKit

// The panel's Files tab (the canvas's Files boards): the workspace as a tree,
// and a read-only preview of one file. Changed files are bold with their +/−.
// Text shows with line numbers and muted highlighting; anything else goes to
// Quick Look. Opening a file slides it in from the right, going back brings the
// tree in from the left.
struct FilesPane: View {
  let model: AppModel
  // The panel tile this tab is in; each tile keeps its own open file.
  let tile: Int
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  var body: some View {
    ZStack(alignment: .top) {
      if let preview = model.previews[tile] {
        FilePreviewView(model: model, preview: preview, tile: tile)
          .transition(side(.trailing))
      } else {
        FileTreeView(model: model, tile: tile).transition(side(.leading))
      }
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
    // The tree and the file slide within the tile, never over the conversation.
    .clipped()
    .animation(reduceMotion ? nil : Motion.ease, value: model.previews[tile] == nil)
  }

  private func side(_ edge: Edge) -> AnyTransition {
    reduceMotion ? .identity : .move(edge: edge).combined(with: .opacity)
  }
}

// MARK: Tree

// Parents and children of the listed paths, built once per listing so a
// redraw walks only the open folders.
struct FileIndex {
  struct Node {
    let entry: WorkspaceTree.Entry
    let name: String
    let depth: Int
    var folder: Bool { entry.kind == .directory }
  }
  private(set) var nodes: [Node] = []
  private var children: [[UInt8]: [Int]] = [:]

  init(_ tree: WorkspaceTree?) {
    guard let tree else { return }
    for entry in tree.entries {
      let parent = Self.parent(entry.path)
      let name = (entry.display_path as NSString).lastPathComponent
      let depth = entry.path.reduce(0) { $1 == 0x2F ? $0 + 1 : $0 }
      children[parent, default: []].append(nodes.count)
      nodes.append(Node(entry: entry, name: name, depth: depth))
    }
    // Folders first, then names as Finder sorts them.
    for key in children.keys {
      children[key]!.sort { a, b in
        let (x, y) = (nodes[a], nodes[b])
        if x.folder != y.folder { return x.folder }
        return x.name.localizedStandardCompare(y.name) == .orderedAscending
      }
    }
  }

  static func parent(_ path: [UInt8]) -> [UInt8] {
    guard let slash = path.lastIndex(of: 0x2F) else { return [] }
    return Array(path[..<slash])
  }

  // Every folder above a path, so a changed file can start out visible.
  static func ancestors(_ path: [UInt8]) -> [[UInt8]] {
    var out: [[UInt8]] = []
    var current = parent(path)
    while !current.isEmpty {
      out.append(current)
      current = parent(current)
    }
    return out
  }

  func visible(open: Set<[UInt8]>) -> [Int] {
    var out: [Int] = []
    func add(_ parent: [UInt8]) {
      for index in children[parent] ?? [] {
        out.append(index)
        if nodes[index].folder && open.contains(nodes[index].entry.path) { add(nodes[index].entry.path) }
      }
    }
    add([])
    return out
  }

  func matching(_ query: String, limit: Int) -> [Int] {
    var out: [Int] = []
    for (index, node) in nodes.enumerated() where !node.folder {
      if node.entry.display_path.localizedCaseInsensitiveContains(query) {
        out.append(index)
        if out.count == limit { break }
      }
    }
    return out
  }
}

private struct FileTreeView: View {
  // Product decision: render at most 500 filter matches and tell the user when more exist.
  private static let searchLimit = 500
  let model: AppModel
  let tile: Int
  @Environment(\.paneSplit) private var split
  @State private var index = FileIndex(nil)
  @State private var open: Set<[UInt8]> = []
  @State private var opened = false
  @State private var query = ""

  var body: some View {
    let changed = changedFiles
    VStack(alignment: .leading, spacing: 6) {
      // Where the files live: the task's branch and the one it started from.
      if let branch = model.changes?.location.branch {
        HStack(spacing: 6) {
          Image(systemName: "arrow.triangle.branch").font(.system(size: 10))
          Text(branch + (model.changes?.location.base_branch.map { " → \($0)" } ?? ""))
            .lineLimit(1).truncationMode(.middle)
        }
        .font(Typeface.mono(11)).foregroundStyle(Palette.fog)
        .padding(.horizontal, 12).frame(height: 20)
      }
      HStack(spacing: 6) {
        Image(systemName: "magnifyingglass").font(.system(size: 11)).foregroundStyle(Palette.fog)
        TextField("Filter files", text: $query).textFieldStyle(.plain).font(Typeface.text(12.5))
      }
      .padding(.horizontal, 10).frame(height: 28)
      .background(RoundedRectangle(cornerRadius: 8).fill(Palette.paper))
      .padding(.horizontal, 10)
      ScrollView {
        LazyVStack(alignment: .leading, spacing: 0) {
          let matches = query.isEmpty ? index.visible(open: open) : index.matching(query, limit: Self.searchLimit + 1)
          let rows = query.isEmpty ? matches : Array(matches.prefix(Self.searchLimit))
          ForEach(rows, id: \.self) { row in
            FileTreeRow(
              node: index.nodes[row], flat: !query.isEmpty, open: open.contains(index.nodes[row].entry.path),
              change: changed[index.nodes[row].entry.path]
            ) { activate(index.nodes[row]) }
            .modifier(FileDrag(node: index.nodes[row], split: split))
          }
          if let error = model.filesError, model.files == nil {
            Text(error).font(Typeface.text(12)).foregroundStyle(Palette.fog)
              .padding(.horizontal, 6).padding(.top, 8)
          }
          if !query.isEmpty && matches.count > Self.searchLimit {
            Text("Showing the first \(Self.searchLimit) matches. Narrow the filter to see other files.")
              .font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
              .fixedSize(horizontal: false, vertical: true).padding(.horizontal, 6).padding(.top, 8)
          }
          if model.files?.truncated == true {
            Text("Large folder: only part of it is listed").font(Typeface.text(11.5))
              .foregroundStyle(Palette.fog).padding(.horizontal, 6).padding(.top, 8)
          }
        }
        .padding(.horizontal, 10).padding(.bottom, 16)
      }
    }
    .onAppear { rebuild() }
    .onChange(of: model.files) { _, _ in rebuild() }
    .onChange(of: model.changes) { _, _ in openChanged() }
  }

  private var changedFiles: [[UInt8]: FileChange] {
    Dictionary((model.changes?.files ?? []).map { ($0.path, $0) }, uniquingKeysWith: { a, _ in a })
  }

  private func rebuild() {
    index = FileIndex(model.files)
    openChanged()
  }

  // Folders holding changed files start open, once per task.
  private func openChanged() {
    guard !opened, model.files != nil, let files = model.changes?.files else { return }
    opened = true
    for file in files { open.formUnion(FileIndex.ancestors(file.path)) }
  }

  private func activate(_ node: FileIndex.Node) {
    if node.folder {
      withAnimation(Motion.ease) {
        if open.contains(node.entry.path) { open.remove(node.entry.path) } else { open.insert(node.entry.path) }
      }
    } else {
      model.openFile(node.entry.path, name: node.entry.display_path, tile: tile)
    }
  }
}

// A file row drags onto a tile to split it, or splits from its menu.
private struct FileDrag: ViewModifier {
  let node: FileIndex.Node
  let split: (@MainActor (PaneDrag, PaneEdge) -> Void)?
  func body(content: Content) -> some View {
    if node.folder {
      content
    } else {
      let item = PaneDrag.file(path: node.entry.path, name: node.entry.display_path)
      content.onDrag { item.provider() }.splitMenu(item, split: split)
    }
  }
}

private struct FileTreeRow: View {
  let node: FileIndex.Node
  let flat: Bool
  let open: Bool
  let change: FileChange?
  let action: () -> Void

  var body: some View {
    Button(action: action) {
      HStack(spacing: 6) {
        Group {
          if node.folder {
            Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold))
              .rotationEffect(.degrees(open ? 90 : 0))
          } else {
            Color.clear
          }
        }
        .frame(width: 10).foregroundStyle(Palette.fog)
        Image(systemName: FileKind(name: node.name, folder: node.folder).symbol)
          .font(.system(size: 11)).frame(width: 14).foregroundStyle(Palette.fog)
        label
        Spacer(minLength: 4)
        if let change {
          HStack(spacing: 4) {
            if let add = change.additions, add > 0 { Text("+\(add)").foregroundStyle(Palette.added) }
            if let del = change.deletions, del > 0 { Text("−\(del)").foregroundStyle(Palette.red) }
          }
          .font(Typeface.text(11.5)).monospacedDigit()
        }
      }
      .padding(.leading, flat ? 6 : 6 + CGFloat(node.depth) * 14).padding(.trailing, 6)
      .frame(height: 26).contentShape(Rectangle())
    }
    .buttonStyle(.tactile(.row, radius: 7)).tip(node.entry.display_path)
  }

  @ViewBuilder private var label: some View {
    let weight: Font.Weight = change == nil ? .regular : .semibold
    if flat {
      let folder = (node.entry.display_path as NSString).deletingLastPathComponent
      Text("\(Text(folder.isEmpty ? "" : folder + "/").foregroundColor(Palette.fog))\(Text(node.name).foregroundColor(Palette.black))")
        .font(Typeface.text(12.5, weight)).lineLimit(1).truncationMode(.head)
    } else {
      Text(node.name).font(Typeface.text(12.5, weight)).foregroundStyle(Palette.black).lineLimit(1)
    }
  }
}

// What a name suggests the file is, for its icon and its preview.
struct FileKind {
  let ext: String
  let type: UTType?
  let folder: Bool
  init(name: String, folder: Bool = false) {
    ext = (name as NSString).pathExtension.lowercased()
    type = UTType(filenameExtension: ext)
    self.folder = folder
  }
  var markdown: Bool { ["md", "markdown", "mdx"].contains(ext) }
  var html: Bool { ["html", "htm"].contains(ext) }
  // Code extensions come first: the system reads .ts as an MPEG stream.
  var symbol: String {
    if folder { return "folder" }
    if Highlighter.family(ext) != nil { return "chevron.left.forwardslash.chevron.right" }
    if markdown { return "doc.text" }
    if let type, type.conforms(to: .image) { return "photo" }
    if let type, type.conforms(to: .pdf) { return "doc.richtext" }
    if let type, type.conforms(to: .audiovisualContent) { return "play.rectangle" }
    return "doc"
  }
}

// MARK: Preview

private struct FilePreviewView: View {
  let model: AppModel
  let preview: FilePreview
  let tile: Int
  @Environment(\.tileChrome) private var chrome
  @State private var source = false

  private var change: FileChange? { model.changes?.files.first { $0.path == preview.path } }
  private var kind: FileKind { FileKind(name: preview.name) }

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      header
      Rectangle().fill(Palette.rule).frame(height: 1)
      switch preview {
      case .loading:
        Spacer()
      case .failed(_, _, let message):
        Text(message).font(Typeface.text(12.5)).foregroundStyle(Palette.fog).padding(14)
        Spacer()
      case .loaded(let content):
        if let text = content.text, kind.markdown && !source {
          MarkdownPreview(text: text)
        } else if content.text != nil, kind.html && !source {
          WebPreview(url: URL(fileURLWithPath: content.absolute_path), root: model.workspace?.path)
        } else if let text = content.text {
          CodeView(
            text: text, ext: kind.markdown ? "" : kind.ext, changed: addedLines(change?.patch),
            arrive: model.arriving.contains(tile))
        } else {
          QuickLookView(url: URL(fileURLWithPath: content.absolute_path))
        }
      }
      ChoiceBar(model: model, path: preview.name, tile: tile)
    }
  }

  private var header: some View {
    HStack(spacing: 6) {
      Button { model.closeFile(tile: tile) } label: {
        HStack(spacing: 3) {
          Image(systemName: "chevron.left").font(.system(size: 10, weight: .semibold))
          Text("Files").font(Typeface.text(12))
        }
        .padding(.horizontal, 6).frame(height: 24).contentShape(Rectangle())
      }
      .buttonStyle(.tactile(.ghost, radius: 6)).foregroundStyle(Palette.fog)
      .accessibilityLabel("Back to files")
      let folder = (preview.name as NSString).deletingLastPathComponent
      Text("\(Text(folder.isEmpty ? "" : folder + "/").foregroundColor(Palette.fog))\(Text((preview.name as NSString).lastPathComponent).foregroundColor(Palette.black))")
        .font(Typeface.mono(11.5)).lineLimit(1).truncationMode(.head).tip(preview.name)
      Spacer(minLength: 4)
      if let change, change.additions != nil || change.deletions != nil {
        HStack(spacing: 4) {
          if let add = change.additions, add > 0 { Text("+\(add)").foregroundStyle(Palette.added) }
          if let del = change.deletions, del > 0 { Text("−\(del)").foregroundStyle(Palette.red) }
        }
        .font(Typeface.text(11.5)).monospacedDigit()
      } else if case .loaded(let content) = preview {
        Text(ByteCountFormatter.string(fromByteCount: Int64(clamping: content.size), countStyle: .file))
          .font(Typeface.text(11.5)).foregroundStyle(Palette.fog).monospacedDigit()
      }
      if kind.markdown || kind.html, case .loaded(let content) = preview, content.text != nil {
        SlidingSegments(options: [(false, "Preview"), (true, "Source")], selection: $source).fixedSize()
      }
      if case .loaded(let content) = preview {
        Button {
          NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: content.absolute_path)])
        } label: {
          Image(systemName: "folder").font(.system(size: 11)).frame(width: 24, height: 24).contentShape(Rectangle())
        }
        .buttonStyle(.tactile(.ghost, radius: 6)).foregroundStyle(Palette.fog)
        .tip("Show in Finder").accessibilityLabel("Show in Finder")
      }
      if let chrome {
        Button(action: chrome.close) {
          Image(systemName: "xmark").font(.system(size: 9, weight: .semibold))
            .frame(width: 20, height: 20).contentShape(Rectangle())
        }
        .buttonStyle(.tactile(.ghost, radius: 5)).foregroundStyle(Palette.fog)
        .tip("Close tile").accessibilityLabel("Close \((preview.name as NSString).lastPathComponent)")
      }
    }
    .padding(.leading, 6).padding(.trailing, chrome?.trailing ?? 10).frame(height: chrome?.height ?? 34)
    .contentShape(Rectangle())
    .onDrag { PaneDrag.tile(chrome?.id ?? tile).provider() }
  }
}

// New line numbers the patch adds, for the green bar beside them.
func addedLines(_ patch: String?) -> Set<Int> {
  guard let patch else { return [] }
  var out: Set<Int> = []
  var line = 0
  for raw in patch.split(separator: "\n", omittingEmptySubsequences: false) {
    if raw.hasPrefix("@@") {
      let target = raw.split(separator: " ").first { $0.hasPrefix("+") }
      line = Int(target?.dropFirst().split(separator: ",").first ?? "") ?? 0
    } else if raw.hasPrefix("+++") || raw.hasPrefix("---") || line == 0 {
      continue
    } else if raw.hasPrefix("+") {
      out.insert(line)
      line += 1
    } else if !raw.hasPrefix("-") && !raw.hasPrefix("\\") {
      line += 1
    }
  }
  return out
}

private struct CodeView: View {
  let text: String
  let ext: String
  let changed: Set<Int>
  // Opened from the thread: the first lines come in one by one, a beat after the chip lands.
  var arrive = false
  @State private var lines: [AttributedString] = []
  @State private var shown = false
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  var body: some View {
    let count = lines.count
    let digits = CGFloat(String(max(count, 1)).count)
    // A short file still starts at the top left of the pane.
    GeometryReader { geo in
      ScrollView([.vertical, .horizontal]) {
        LazyVStack(alignment: .leading, spacing: 0) {
          ForEach(0..<count, id: \.self) { index in
            HStack(spacing: 0) {
              Text("\(index + 1)").foregroundStyle(Palette.codeComment)
                .frame(width: digits * 7.5 + 4, alignment: .trailing).padding(.trailing, 12)
              Text(lines[index]).fixedSize()
            }
            .frame(height: 18, alignment: .leading)
            .padding(.leading, 6).padding(.trailing, 14)
            .overlay(alignment: .leading) {
              if changed.contains(index + 1) { Rectangle().fill(Palette.added).frame(width: 3) }
            }
            .opacity(shown ? 1 : 0).offset(y: shown ? 0 : 6)
            .animation(arrival(index), value: shown)
          }
        }
        .padding(.vertical, 8)
        .frame(minWidth: geo.size.width, minHeight: geo.size.height, alignment: .topLeading)
      }
    }
    .font(Typeface.mono(11.5)).foregroundStyle(Palette.ink)
    .textSelection(.enabled)
    .task(id: text) {
      let (text, ext) = (text, ext)
      let first = lines.isEmpty
      lines = await Task.detached(priority: .userInitiated) { Highlighter.lines(text, ext: ext) }.value
      // Only the first read arrives; a reread of a changed file just updates.
      guard first && arrive && !reduceMotion else {
        shown = true
        return
      }
      try? await Task.sleep(for: .milliseconds(120))
      shown = true
    }
  }
  // Lines below the first screen come in together with the last of it.
  private func arrival(_ index: Int) -> Animation? {
    guard arrive && !reduceMotion else { return nil }
    return Motion.ease.delay(Double(min(index, 40)) * 0.018)
  }
}

// MARK: Highlighting

// A small tokenizer for keywords, strings, comments and numbers in common
// languages, line by line with block comments carried across lines.
nonisolated enum Highlighter {
  enum Family { case slash, hash, dash }

  static func family(_ ext: String) -> Family? {
    switch ext {
    case "ts", "tsx", "js", "jsx", "mjs", "cjs", "swift", "rs", "go", "java", "kt", "kts", "c", "h", "cc",
      "cpp", "hpp", "m", "mm", "cs", "scala", "dart", "php", "css", "scss", "less", "json", "jsonc", "zig":
      return .slash
    case "py", "rb", "sh", "bash", "zsh", "fish", "yaml", "yml", "toml", "r", "pl", "ini", "conf", "nix":
      return .hash
    case "sql", "lua", "hs": return .dash
    default: return nil
    }
  }

  static let keywords: Set<String> = [
    "and", "any", "as", "async", "await", "break", "case", "catch", "class", "const", "continue", "crate", "def",
    "default", "defer", "del", "do", "dyn", "elif", "else", "enum", "except", "export", "extends", "extension",
    "false", "False", "final", "finally", "fn", "for", "from", "func", "function", "go", "guard", "if", "impl",
    "implements", "import", "in", "inout", "interface", "internal", "is", "lambda", "let", "loop", "match", "mod",
    "module", "mut", "new", "nil", "None", "not", "null", "or", "override", "package", "pass", "private",
    "protocol", "pub", "public", "raise", "readonly", "ref", "return", "self", "Self", "some", "static",
    "struct", "super", "switch", "this", "throw", "throws", "trait", "true", "True", "try", "type",
    "typealias", "undefined", "unsafe", "use", "var", "void", "where", "while", "with", "yield",
    "select", "SELECT", "FROM", "WHERE", "INSERT", "UPDATE", "DELETE", "JOIN", "end", "then", "local",
  ]

  static func lines(_ text: String, ext: String) -> [AttributedString] {
    let raw = text.split(separator: "\n", omittingEmptySubsequences: false)
    guard let family = family(ext) else { return raw.map { AttributedString(String($0)) } }
    var inBlock = false
    return raw.map { line(String($0), family, &inBlock) }
  }

  private static func piece(_ text: Substring, _ color: Color?) -> AttributedString {
    var out = AttributedString(String(text))
    if let color { out.foregroundColor = color }
    return out
  }

  private static func line(_ text: String, _ family: Family, _ inBlock: inout Bool) -> AttributedString {
    var out = AttributedString()
    var i = text.startIndex
    var plain = i
    func flush(_ end: String.Index) {
      if plain < end { out += piece(text[plain..<end], nil) }
    }
    while i < text.endIndex {
      let rest = text[i...]
      if inBlock {
        let close = rest.dropFirst(2).range(of: "*/")
        let end = close?.upperBound ?? text.endIndex
        out += piece(text[i..<end], Palette.codeComment)
        i = end
        plain = i
        inBlock = close == nil
        continue
      }
      let c = text[i]
      if (family == .slash && rest.hasPrefix("//")) || (family == .hash && c == "#")
        || (family == .dash && rest.hasPrefix("--"))
      {
        flush(i)
        out += piece(rest, Palette.codeComment)
        return out
      }
      if family == .slash && rest.hasPrefix("/*") {
        flush(i)
        inBlock = true
        continue
      }
      if c == "\"" || c == "'" || c == "`" {
        flush(i)
        var j = text.index(after: i)
        while j < text.endIndex && text[j] != c {
          j = text[j] == "\\" ? text.index(j, offsetBy: 2, limitedBy: text.endIndex) ?? text.endIndex : text.index(after: j)
        }
        let end = j < text.endIndex ? text.index(after: j) : text.endIndex
        out += piece(text[i..<end], Palette.codeString)
        i = end
        plain = i
        continue
      }
      if c.isLetter || c == "_" || c.isNumber {
        var j = i
        while j < text.endIndex && (text[j].isLetter || text[j].isNumber || text[j] == "_") { j = text.index(after: j) }
        let word = text[i..<j]
        let color: Color? =
          c.isNumber ? Palette.codeNumber : keywords.contains(String(word)) ? Palette.codeKeyword : nil
        if let color {
          flush(i)
          out += piece(word, color)
          plain = j
        }
        i = j
        continue
      }
      i = text.index(after: i)
    }
    flush(text.endIndex)
    return out
  }
}

// MARK: Markdown

// Enough to read a README or a design note.
private struct MarkdownPreview: View {
  let text: String

  var body: some View {
    ScrollView {
      MarkdownText(text: text).padding(16)
    }
    .textSelection(.enabled)
  }
}

// Under a file that shows one of the open question's choices: step through
// the choices with files, and choose this one without going back to the thread.
private struct ChoiceBar: View {
  let model: AppModel
  let path: String
  let tile: Int
  var body: some View {
    let options = (model.control?.question_options ?? []).filter { $0.preview != nil }
    if let index = options.firstIndex(where: { AppModel.relative($0.preview!, in: nil) == AppModel.relative(path, in: nil) }) {
      HStack(spacing: 8) {
        Button { step(options, index - 1) } label: { Image(systemName: "chevron.left").frame(width: 26, height: 26) }
          .buttonStyle(.tactile(.ghost, radius: 7)).disabled(index == 0).accessibilityLabel("Previous choice")
        Button { step(options, index + 1) } label: { Image(systemName: "chevron.right").frame(width: 26, height: 26) }
          .buttonStyle(.tactile(.ghost, radius: 7)).disabled(index == options.count - 1).accessibilityLabel("Next choice")
        Text("Choice \(index + 1) of \(options.count)").font(Typeface.text(12)).foregroundStyle(Palette.fog).monospacedDigit()
        Spacer(minLength: 8)
        Button { model.answer(options[index]) } label: {
          Text("Choose \(options[index].label)").font(Typeface.text(12.5, .medium)).lineLimit(1)
            .foregroundStyle(Palette.onBrand).padding(.horizontal, 12).frame(height: 28)
            .background(RoundedRectangle(cornerRadius: 8).fill(Palette.brand))
        }
        .buttonStyle(.tactile(.solid, radius: 8)).disabled(!model.canAct)
      }
      .font(.system(size: 11, weight: .semibold)).foregroundStyle(Palette.ink)
      .padding(.horizontal, 10).frame(height: 44)
      .overlay(alignment: .top) { Rectangle().fill(Palette.rule).frame(height: 1) }
    }
  }
  private func step(_ options: [QuestionOption], _ index: Int) {
    if let path = options[index].preview { model.openFile(atPath: path, tile: tile) }
  }
}

// A web page from the workspace, drawn the way a browser would. Quick Look's
// HTML preview stays blank in the app. Pages may read files beside them in the
// workspace, such as fonts and images; nothing outside it.
private struct WebPreview: NSViewRepresentable {
  let url: URL
  let root: String?
  func makeNSView(context: Context) -> WKWebView {
    let view = WKWebView(frame: .zero, configuration: WKWebViewConfiguration())
    load(view)
    return view
  }
  func updateNSView(_ view: WKWebView, context: Context) {
    if view.url?.standardizedFileURL != url.standardizedFileURL { load(view) }
  }
  private func load(_ view: WKWebView) {
    var access = url.deletingLastPathComponent()
    if let root, url.standardizedFileURL.path.hasPrefix(URL(fileURLWithPath: root).standardizedFileURL.path + "/") {
      access = URL(fileURLWithPath: root, isDirectory: true)
    }
    view.loadFileURL(url, allowingReadAccessTo: access)
  }
}

// MARK: Quick Look

// Images, PDFs, video and anything not shown as text.
private struct QuickLookView: NSViewRepresentable {
  let url: URL
  func makeNSView(context: Context) -> QLPreviewView {
    let view = QLPreviewView(frame: .zero, style: .normal)!
    view.autostarts = true
    view.previewItem = url as NSURL
    return view
  }
  func updateNSView(_ view: QLPreviewView, context: Context) {
    if (view.previewItem as? NSURL)?.isEqual(url as NSURL) != true { view.previewItem = url as NSURL }
  }
  static func dismantleNSView(_ view: QLPreviewView, coordinator: ()) { view.close() }
}
