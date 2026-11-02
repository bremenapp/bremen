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
    if let image = NSImage(contentsOfFile: file.path) {
      Image(nsImage: image).resizable().scaledToFit().frame(maxWidth: 220, maxHeight: 140)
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
        HStack(spacing: 8) { ForEach(items) { chip($0) } }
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

private struct AttachmentInput: ViewModifier {
  let model: AppModel
  let newTask: Bool
  func body(content: Content) -> some View {
    content.onPasteCommand(of: [.fileURL, .image]) { receive($0) }
      .onDrop(of: [UTType.fileURL.identifier, UTType.image.identifier], isTargeted: nil) { providers in
        receive(providers)
        return !providers.isEmpty
      }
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
