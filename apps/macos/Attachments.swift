import AppKit
import SwiftUI
import UniformTypeIdentifiers

struct TaskAttachment: Identifiable, Equatable {
  let id: UUID
  let name: String
  let path: String
}

extension AppModel {
  func attach(_ source: URL, newTask: Bool) {
    do {
      let source = source.standardizedFileURL
      let directory = try attachmentDirectory(newTask: newTask)
      let id = UUID()
      let target = directory.appendingPathComponent(id.uuidString + "-" + source.lastPathComponent)
      let attributes = try FileManager.default.attributesOfItem(atPath: source.path)
      guard attributes[.type] as? FileAttributeType == .typeRegular else {
        error = "Attach a file."
        return
      }
      try FileManager.default.copyItem(at: source, to: target)
      let item = TaskAttachment(id: id, name: source.lastPathComponent, path: target.path)
      if newTask { newAttachments.append(item) } else { attachments.append(item) }
    } catch { self.error = "Couldn't save the attachment: " + error.localizedDescription }
  }
  func attachImage(_ data: Data, newTask: Bool) {
    do {
      guard let bitmap = NSBitmapImageRep(data: data), let png = bitmap.representation(using: .png, properties: [:]) else {
        error = "Couldn't read the image."
        return
      }
      let id = UUID()
      let target = try attachmentDirectory(newTask: newTask).appendingPathComponent(id.uuidString + ".png")
      try png.write(to: target, options: .atomic)
      let item = TaskAttachment(id: id, name: "Image.png", path: target.path)
      if newTask { newAttachments.append(item) } else { attachments.append(item) }
    } catch { self.error = "Couldn't save the image: " + error.localizedDescription }
  }
  private func attachmentDirectory(newTask: Bool) throws -> URL {
    guard let dataDirectory else { throw NativeFailure(message: "Open app data before attaching a file.") }
    let scope = newTask ? "draft-" + attachmentDraftID.uuidString : String(selected ?? 0)
    let directory = dataDirectory.appendingPathComponent("attachments", isDirectory: true).appendingPathComponent(scope, isDirectory: true)
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true,
      attributes: [.posixPermissions: 0o700])
    return directory
  }
  func attachmentText(_ items: [TaskAttachment]) -> String {
    items.isEmpty ? "" : "\n\nAttached files:\n" + items.map { "- \($0.name): \($0.path)" }.joined(separator: "\n")
  }
}

struct AttachmentChips: View {
  let items: [TaskAttachment]
  let remove: (UUID) -> Void
  var body: some View {
    if !items.isEmpty {
      ScrollView(.horizontal) {
        HStack(spacing: 8) {
          ForEach(items) { item in
            HStack(spacing: 6) {
              Image(systemName: "paperclip")
              Text(item.name).lineLimit(1)
              Button { remove(item.id) } label: { Image(systemName: "xmark").font(.system(size: 9)) }
                .buttonStyle(.plain).accessibilityLabel("Remove " + item.name)
            }.font(Typeface.text(11.5)).foregroundStyle(Palette.ink).padding(8)
              .background(RoundedRectangle(cornerRadius: 7).fill(Palette.soft))
          }
        }
      }.scrollIndicators(.never)
    }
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
