import AppKit
import SwiftUI

// The panel on the right: the plan and what changed.

enum ReviewPane {
  // Product decision: 360pt, and 560pt while a file's diff is open.
  nonisolated static let defaultWidth: CGFloat = 360
  static let readingWidth: CGFloat = 560
}

// The button at the right end of the header opens and closes the panel: on the
// task's header while the panel is closed, on the panel's while it is open, so it
// does not move.
struct PaneButton: View {
  let open: Bool
  let toggle: () -> Void
  var body: some View {
    Button(action: toggle) {
      Glyph(kind: .panel, size: 16).foregroundStyle(open ? Palette.ink : Palette.quiet)
        .overlay {
          if open {
            UnevenRoundedRectangle(bottomTrailingRadius: 2, topTrailingRadius: 2).frame(width: 4, height: 10).offset(x: 4)
              .foregroundStyle(Palette.ink)
          }
        }
        .frame(width: 30, height: 30)
        .background(RoundedRectangle(cornerRadius: 8).fill(open ? Palette.sheetSelection : Palette.card))
        .overlay { if !open { RoundedRectangle(cornerRadius: 8).strokeBorder(Palette.rule) } }
        .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .tip(open ? "Hide panel, ⌥⌘0" : "Show panel, ⌥⌘0")
    .accessibilityLabel(open ? "Hide Panel" : "Show Panel")
  }
}

struct ChangesPane: View {
  let changes: WorkspaceChanges?
  // A failed read keeps the last list and says so in one line; the reason is its tip.
  var error: String? = nil
  let open: (FileChange) -> Void
  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 0) {
        if let error {
          Label("Couldn't refresh", systemImage: "exclamationmark.circle").font(Typeface.text(12)).foregroundStyle(Palette.fog)
            .padding(.vertical, 8).tip(error)
        }
        if let changes {
          if !changes.baseline_available {
            Text("No saved starting point to compare against.").font(Typeface.text(12)).foregroundStyle(Palette.fog).padding(.vertical, 8)
          }
          if changes.files.isEmpty {
            Text("No changed files").font(Typeface.text(12.5)).foregroundStyle(Palette.fog).padding(.vertical, 8)
          }
          ForEach(changes.files, id: \.display_path) { file in FileRow(file: file) { open(file) } }
        }
      }
      .frame(maxWidth: .infinity, alignment: .leading).padding(.bottom, 16)
    }
    .scrollIndicators(.never)
  }
}

// The letter is the file's Git status.
private struct FileRow: View {
  let file: FileChange
  let open: () -> Void
  private var name: String { (file.display_path as NSString).lastPathComponent }
  private var folder: String { (file.display_path as NSString).deletingLastPathComponent }
  private var letter: String {
    switch file.status {
    case .added: "A"
    case .deleted: "D"
    case .modified: "M"
    case .typeChanged, .modeChanged: "T"
    }
  }
  var body: some View {
    Button(action: open) {
      HStack(spacing: 10) {
        Text(letter).font(Typeface.text(12, .medium)).foregroundStyle(Palette.fog).frame(width: 12)
        VStack(alignment: .leading, spacing: 0) {
          Text(name).font(Typeface.text(13, .medium)).foregroundStyle(Palette.ink).lineLimit(1).frame(height: 17.5)
          if !folder.isEmpty { Text(folder).font(Typeface.text(12)).foregroundStyle(Palette.fog).lineLimit(1).frame(height: 17.5) }
        }
        Spacer(minLength: 8)
        FileCounts(file: file)
      }
      .padding(.vertical, 9).contentShape(Rectangle())
      .overlay(alignment: .bottom) { Rectangle().fill(Palette.hair).frame(height: 1) }
    }
    .buttonStyle(.plain).tip(file.display_path)
  }
}

// "+6 −1".
struct FileCounts: View {
  let file: FileChange
  var body: some View {
    HStack(spacing: 6) {
      if let add = file.additions, add > 0 { Text("+\(add)").foregroundStyle(Palette.quiet) }
      if let del = file.deletions, del > 0 { Text("−\(del)").foregroundStyle(Palette.fog) }
    }
    .font(Typeface.text(12)).monospacedDigit()
  }
}

// A unified diff with old and new line numbers. Hunk headers become quiet
// separators; file headers are dropped because the row already names the file.
struct DiffView: View {
  let patch: String

  private struct Line: Identifiable {
    enum Kind { case context, added, removed, hunk }
    let id: Int
    let kind: Kind
    let old: Int?
    let new: Int?
    let text: String
  }

  private var lines: [Line] {
    var out: [Line] = []
    var old = 0
    var new = 0
    let all = patch.split(separator: "\n", omittingEmptySubsequences: false)
    let last = all.count - 1
    for (index, raw) in all.enumerated() {
      let line = String(raw)
      if line.hasPrefix("@@") {
        let numbers = line.split(separator: " ").dropFirst().prefix(2).map {
          Int($0.dropFirst().split(separator: ",").first ?? "") ?? 0
        }
        old = numbers.first ?? 0
        new = numbers.dropFirst().first ?? 0
        let context = line.components(separatedBy: "@@").last?.trimmingCharacters(in: .whitespaces) ?? ""
        out.append(Line(id: index, kind: .hunk, old: nil, new: nil, text: context))
      } else if line.hasPrefix("+++") || line.hasPrefix("---") || line.hasPrefix("diff ")
        || line.hasPrefix("index ") || line.hasPrefix("\\") || line.hasPrefix("new file")
        || line.hasPrefix("deleted file") || line.hasPrefix("similarity") || line.hasPrefix("rename")
      {
        continue
      } else if line.hasPrefix("+") {
        out.append(Line(id: index, kind: .added, old: nil, new: new, text: String(line.dropFirst())))
        new += 1
      } else if line.hasPrefix("-") {
        out.append(Line(id: index, kind: .removed, old: old, new: nil, text: String(line.dropFirst())))
        old += 1
      } else {
        // Context lines start after the first hunk; a trailing newline adds none.
        guard old > 0 || new > 0, !(line.isEmpty && index == last) else { continue }
        out.append(Line(id: index, kind: .context, old: old, new: new, text: String(line.dropFirst())))
        old += 1
        new += 1
      }
    }
    return out
  }

  var body: some View {
    LazyVStack(alignment: .leading, spacing: 0) { ForEach(lines) { row($0) } }
      .font(Typeface.mono(12)).textSelection(.enabled).padding(.bottom, 16)
  }

  @ViewBuilder private func row(_ line: Line) -> some View {
    if line.kind == .hunk {
      // The first hunk starts the list; a later one marks the lines skipped.
      if line.id > lines.first!.id + 3 || !line.text.isEmpty {
        Text(line.text.isEmpty ? "⋯" : line.text).lineLimit(1).foregroundStyle(Palette.fog).padding(.leading, 62).frame(height: 22)
      }
    } else {
      HStack(alignment: .top, spacing: 12) {
        Text((line.new ?? line.old).map(String.init) ?? "").foregroundStyle(Palette.fog).frame(width: 32, alignment: .trailing)
        Text(line.text.isEmpty ? " " : line.text).foregroundStyle(Palette.ink).fixedSize(horizontal: false, vertical: true)
        Spacer(minLength: 0)
      }
      .padding(.vertical, 2).padding(.trailing, 16)
      .background(line.kind == .added ? Palette.addedFill : line.kind == .removed ? Palette.removedFill : Color.clear)
    }
  }
}
