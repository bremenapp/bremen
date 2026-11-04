import AppKit
import SwiftUI
import UniformTypeIdentifiers

struct TaskAttachment: Identifiable, Equatable {
  let id: String
  let name: String
  let path: String
}

extension AppModel {
  // The host copies the file into app data, so the source can go away.
  func attach(_ source: URL, newTask: Bool, then done: @escaping @MainActor @Sendable () -> Void = {}) {
    let task = selected
    let request = NativeRequests.ImportAttachment(
      source: source.standardizedFileURL.path, task_id: newTask ? nil : task, draft_id: newTask ? attachmentDraftID.uuidString : nil)
    native.call(request) { [weak self] result in
      done()
      guard let self else { return }
      switch result {
      case .success(let record):
        let item = TaskAttachment(id: record.id, name: record.name, path: record.path)
        if newTask { self.newAttachments.append(item) } else if let task { self.attachmentDrafts[task, default: []].append(item) }
      case .failure(let failure): self.failed(failure)
      }
    }
  }
  func attachImage(_ data: Data, newTask: Bool) {
    do {
      guard let bitmap = NSBitmapImageRep(data: data), let png = bitmap.representation(using: .png, properties: [:]) else {
        error = "Couldn't read the image."
        return
      }
      let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
      try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
      let file = folder.appendingPathComponent("Image.png")
      try png.write(to: file, options: .atomic)
      attach(file, newTask: newTask) { try? FileManager.default.removeItem(at: folder) }
    } catch { self.error = "Couldn't save the image: " + error.localizedDescription }
  }
  func removeAttachment(_ id: String, newTask: Bool) {
    guard newTask else { return attachments.removeAll { $0.id == id } }
    newAttachments.removeAll { $0.id == id }
    native.call(NativeRequests.DiscardDraftAttachment(id: id, draft_id: attachmentDraftID.uuidString)) { _ in }
  }
}

// The message a user sent, split from the attachment list the host added.
struct AttachedMessage {
  private static let marker = "\n\nAttached files (saved local copies):\n"
  private struct File: Decodable {
    let name: String
    let path: String
  }
  let body: String
  let files: [(name: String, path: String)]
  init(_ text: String) {
    guard let range = text.range(of: Self.marker, options: .backwards),
      let saved = try? JSONDecoder().decode([File].self, from: Data(text[range.upperBound...].utf8))
    else {
      body = text
      files = []
      return
    }
    body = String(text[..<range.lowerBound])
    files = saved.map { ($0.name, $0.path) }
  }
}

struct AttachedPreview: View {
  let file: (name: String, path: String)
  var body: some View {
    if let image = NSImage(contentsOfFile: file.path), image.size.width > 0, image.size.height > 0 {
      // Product decision: a preview fits in 220 by 140pt, never larger than the image.
      let scale = min(220 / image.size.width, 140 / image.size.height, 1)
      Image(nsImage: image).resizable().frame(width: image.size.width * scale, height: image.size.height * scale)
        .clipShape(RoundedRectangle(cornerRadius: 8)).accessibilityLabel(file.name)
    } else {
      Label(file.name, systemImage: "doc").font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
    }
  }
}

struct AttachmentChips: View {
  let items: [TaskAttachment]
  let remove: (String) -> Void
  var body: some View {
    if !items.isEmpty {
      ScrollView(.horizontal) {
        // Chips line up with the typed text, not the editor's edge.
        HStack(spacing: 8) { ForEach(items) { chip($0) } }.padding(.leading, EditorInset.leading)
      }
      .scrollIndicators(.never)
    }
  }
  private func chip(_ item: TaskAttachment) -> some View {
    HStack(spacing: 9) {
      Group {
        if let image = NSImage(contentsOfFile: item.path) {
          Image(nsImage: image).resizable().scaledToFill().frame(width: 34, height: 34).clipped()
        } else {
          Image(systemName: "doc").font(.system(size: 13)).foregroundStyle(Palette.fog)
        }
      }
      .frame(width: 34, height: 34).background(Palette.soft).clipShape(RoundedRectangle(cornerRadius: 5))
      Text(item.name).font(Typeface.text(12.5)).foregroundStyle(Palette.ink).lineLimit(1)
      Button { remove(item.id) } label: {
        Image(systemName: "xmark").font(.system(size: 9, weight: .medium)).foregroundStyle(Palette.fog)
      }
      .buttonStyle(.plain).accessibilityLabel("Remove " + item.name)
    }
    .padding(.leading, 5).padding(.trailing, 10).frame(height: 44)
    .background(RoundedRectangle(cornerRadius: 8).fill(Palette.sheet))
    .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Palette.rule))
  }
}

// The message box on screen, which the Paste menu item asks first. The text view
// would otherwise take the paste as text before SwiftUI sees it.
@MainActor enum PasteAttachments {
  private static var receiver: (id: UUID, take: () -> Bool)?
  // Only the message box being edited takes it; a composing input method keeps its text.
  static func take(_ responder: NSResponder?) -> Bool {
    guard let editor = responder as? NSTextView, !editor.isFieldEditor, !editor.hasMarkedText() else { return false }
    return receiver?.take() ?? false
  }
  static func listen(_ id: UUID, _ take: @escaping () -> Bool) { receiver = (id, take) }
  static func stop(_ id: UUID) { if receiver?.id == id { receiver = nil } }
}

private struct AttachmentInput: ViewModifier {
  let model: AppModel
  let newTask: Bool
  @State private var id = UUID()
  func body(content: Content) -> some View {
    content
      .onDrop(of: [UTType.fileURL.identifier, UTType.image.identifier], isTargeted: nil) { providers in
        receive(providers)
        return !providers.isEmpty
      }
      .onAppear { PasteAttachments.listen(id, paste) }
      .onDisappear { PasteAttachments.stop(id) }
  }
  // Files attach; an image attaches only when nothing was copied as text, so
  // text with a picture beside it pastes as text.
  private func paste() -> Bool {
    let board = NSPasteboard.general
    let files = board.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL] ?? []
    if !files.isEmpty {
      files.forEach { model.attach($0, newTask: newTask) }
      return true
    }
    guard board.string(forType: .string) == nil, let image = board.data(forType: .png) ?? board.data(forType: .tiff) else { return false }
    model.attachImage(image, newTask: newTask)
    return true
  }
  private func receive(_ providers: [NSItemProvider]) {
    for provider in providers {
      if provider.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) {
        provider.loadItem(forTypeIdentifier: UTType.fileURL.identifier, options: nil) { value, _ in
          let url = (value as? URL) ?? (value as? Data).flatMap { URL(dataRepresentation: $0, relativeTo: nil) }
          if let url { Task { @MainActor in model.attach(url, newTask: newTask) } }
        }
      } else if let type = provider.registeredTypeIdentifiers.first(where: { UTType($0)?.conforms(to: .image) == true }) {
        provider.loadDataRepresentation(forTypeIdentifier: type) { data, _ in
          if let data { Task { @MainActor in model.attachImage(data, newTask: newTask) } }
        }
      }
    }
  }
}
extension View {
  func acceptsAttachments(_ model: AppModel, newTask: Bool = false) -> some View {
    modifier(AttachmentInput(model: model, newTask: newTask))
  }
}
