import AppKit
import Observation
import SwiftUI

// An MCP server asking the user for input mid-task (`mcp_elicitation`). The
// server's text is untrusted and shown verbatim. A form sends only the fields
// the user entered; defaults are hints, never implicit answers. A link opens
// only in the browser, on the user's click. Decline refuses; × dismisses the
// request without refusing. Drafts stay in memory for this pending request,
// including across navigation, and never enter persistent storage.
@Observable final class ElicitationDraft {
  let request: UInt64
  let detail: JSON
  var values: [String: ElicitationField.Value] = [:]
  var opened = false

  init(request: UInt64, detail: JSON) {
    self.request = request
    self.detail = detail
  }
}

struct ElicitationCard: View {
  let detail: JSON
  let respond: (ElicitationDecision, JSON?) -> Void
  let enabled: Bool
  @Bindable var draft: ElicitationDraft

  private var params: JSON { detail["params"] }
  private var server: String { params["serverName"].text }
  private var link: URL? {
    guard params["mode"].text == "url", let url = URL(string: params["url"].text),
      ["https", "http"].contains(url.scheme?.lowercased() ?? "")
    else { return nil }
    return url
  }
  private var fields: [ElicitationField] { ElicitationField.parse(params["requestedSchema"]) }
  private var complete: Bool { fields.allSatisfy { !$0.required || draft.values[$0.name]?.answered == true } }

  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      HStack(alignment: .firstTextBaseline, spacing: 8) {
        Text(link == nil ? "Input requested" : "Link requested").font(Typeface.text(13.5, .semibold))
          .foregroundStyle(Palette.ink)
        if !server.isEmpty { Text(verbatim: server).font(Typeface.text(12)).foregroundStyle(Palette.fog).lineLimit(1) }
        Spacer(minLength: 8)
        Button { respond(.cancel, nil) } label: {
          Image(systemName: "xmark").font(.system(size: 10, weight: .semibold)).frame(width: 22, height: 22)
        }
        .buttonStyle(.tactile(.ghost, radius: 6)).foregroundStyle(Palette.fog)
        .tip("Dismiss without answering").accessibilityLabel("Dismiss")
      }
      let message = params["message"].text
      if !message.isEmpty {
        Text(verbatim: message).font(Typeface.text(13)).foregroundStyle(Palette.ink)
          .fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
      }
      if let link {
        Text(verbatim: link.absoluteString).font(Typeface.mono(11.5)).foregroundStyle(Palette.ink)
          .lineLimit(2).truncationMode(.middle).textSelection(.enabled)
          .padding(.horizontal, 8).padding(.vertical, 6).frame(maxWidth: .infinity, alignment: .leading)
          .background(RoundedRectangle(cornerRadius: 8).fill(Palette.sheet))
      } else {
        VStack(alignment: .leading, spacing: 10) {
          ForEach(fields, id: \.name) { field in
            ElicitationFieldView(field: field, value: binding(field.name))
          }
        }
      }
      HStack(spacing: 6) {
        Spacer()
        Button("Decline") { respond(.decline, nil) }.buttonStyle(CardButton(primary: false))
        if let link {
          if draft.opened {
            Button("Done") { respond(.accept, nil) }.buttonStyle(CardButton(primary: true))
          } else {
            Button("Open Link") {
              NSWorkspace.shared.open(link)
              draft.opened = true
            }
            .buttonStyle(CardButton(primary: true))
          }
        } else {
          Button("Submit") { respond(.accept, content) }.buttonStyle(CardButton(primary: true))
            .disabled(!complete)
        }
      }
    }
    .disabled(!enabled)
  }

  private func binding(_ name: String) -> Binding<ElicitationField.Value?> {
    Binding(get: { draft.values[name] }, set: { draft.values[name] = $0 })
  }
  // Only what the user entered; the core checks types, ranges and choices.
  private var content: JSON {
    var object: [String: JSON] = [:]
    for field in fields { if let value = draft.values[field.name]?.json(field) { object[field.name] = value } }
    return .object(object)
  }
}

struct ElicitationField {
  enum Kind { case text, number(integer: Bool), flag, choice, choices }
  struct Option { let value: String; let title: String }
  enum Value: Equatable {
    case text(String), flag(Bool), choice(String), choices(Set<String>)
    var answered: Bool {
      switch self {
      case .text(let text): !text.trimmingCharacters(in: .whitespaces).isEmpty
      case .flag, .choice: true
      case .choices(let set): !set.isEmpty
      }
    }
    func json(_ field: ElicitationField) -> JSON? {
      guard answered else { return nil }
      switch (self, field.kind) {
      case (.text(let text), .number(let integer)):
        let trimmed = text.trimmingCharacters(in: .whitespaces)
        if integer, let value = Int64(trimmed) { return .integer(value) }
        if !integer, let value = Double(trimmed) { return .number(value) }
        return .string(trimmed)  // the core names the field it rejects
      case (.text(let text), _): return .string(text)
      case (.flag(let flag), _): return .bool(flag)
      case (.choice(let value), _): return .string(value)
      case (.choices(let set), _): return .array(field.options.map(\.value).filter(set.contains).map(JSON.string))
      }
    }
  }
  let name: String
  let title: String
  let note: String
  let required: Bool
  let kind: Kind
  let options: [Option]
  let hint: String

  // Required fields first in the server's order, then the rest by name.
  static func parse(_ schema: JSON) -> [ElicitationField] {
    guard case .object(let properties) = schema["properties"] else { return [] }
    let required = schema["required"].items.map(\.text)
    let names = required.filter { properties[$0] != nil } + properties.keys.filter { !required.contains($0) }.sorted()
    return names.map { name in
      let field = properties[name] ?? .null
      let choices = options(field), itemChoices = options(field["items"])
      let kind: Kind =
        switch field["type"].text {
        case "boolean": .flag
        case "number": .number(integer: false)
        case "integer": .number(integer: true)
        case "array": .choices
        default: choices.isEmpty ? .text : .choice
        }
      let hint: String =
        switch field["default"] {
        case .string(let value): value
        case .integer(let value): String(value)
        case .number(let value): String(value)
        default: ""
        }
      return ElicitationField(
        name: name, title: field["title"].text.isEmpty ? name : field["title"].text,
        note: field["description"].text, required: required.contains(name), kind: kind,
        options: kind == .choices ? itemChoices : choices, hint: hint)
    }
  }
  private static func options(_ schema: JSON) -> [Option] {
    let titles = schema["enumNames"].items.map(\.text)
    let plain = schema["enum"].items.enumerated().map { index, value in
      Option(value: value.text, title: titles.indices.contains(index) ? titles[index] : value.text)
    }
    let named = (schema["oneOf"].items + schema["anyOf"].items).map { option in
      Option(value: option["const"].text, title: option["title"].text.isEmpty ? option["const"].text : option["title"].text)
    }
    return plain + named
  }
}

extension ElicitationField.Kind: Equatable {}

private struct ElicitationFieldView: View {
  let field: ElicitationField
  @Binding var value: ElicitationField.Value?
  @FocusState private var focused: Bool

  var body: some View {
    VStack(alignment: .leading, spacing: 5) {
      HStack(spacing: 6) {
        Text(verbatim: field.title).font(Typeface.text(12.5, .medium)).foregroundStyle(Palette.ink)
        if !field.required { Text("Optional").font(Typeface.text(11.5)).foregroundStyle(Palette.fog) }
      }
      if !field.note.isEmpty {
        Text(verbatim: field.note).font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
          .fixedSize(horizontal: false, vertical: true)
      }
      control
    }
  }

  @ViewBuilder private var control: some View {
    switch field.kind {
    case .text, .number:
      TextField(field.hint, text: textBinding).textFieldStyle(.plain).font(Typeface.text(13))
        .padding(.horizontal, 10).frame(height: 30)
        .background(RoundedRectangle(cornerRadius: 7).fill(Palette.sheet))
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(focused ? Palette.brand : Palette.rule))
        .focused($focused)
        .accessibilityLabel(field.title)
    case .flag:
      HStack(spacing: 4) {
        chip("Yes", on: value == .flag(true)) { value = .flag(true) }
        chip("No", on: value == .flag(false)) { value = .flag(false) }
      }
    case .choice:
      Flow(spacing: 4) {
        ForEach(field.options, id: \.value) { option in
          chip(option.title, on: value == .choice(option.value)) { value = .choice(option.value) }
        }
      }
    case .choices:
      Flow(spacing: 4) {
        ForEach(field.options, id: \.value) { option in
          let chosen = chosenSet.contains(option.value)
          chip(option.title, on: chosen, check: true) {
            var next = chosenSet
            if chosen { next.remove(option.value) } else { next.insert(option.value) }
            value = .choices(next)
          }
        }
      }
    }
  }

  private var chosenSet: Set<String> { if case .choices(let set) = value { set } else { [] } }
  private var textBinding: Binding<String> {
    Binding(get: { if case .text(let text) = value { text } else { "" } }, set: { value = .text($0) })
  }
  private func chip(_ title: String, on: Bool, check: Bool = false, action: @escaping () -> Void) -> some View {
    Button(action: action) {
      HStack(spacing: 5) {
        if check { Image(systemName: on ? "checkmark.square.fill" : "square").font(.system(size: 11)) }
        Text(verbatim: title)
      }
      .font(Typeface.text(12.5, on ? .medium : .regular))
      .foregroundStyle(on && !check ? Palette.onBrand : Palette.ink)
      .padding(.horizontal, 10).frame(height: 28)
      .background(RoundedRectangle(cornerRadius: 7).fill(on && !check ? Palette.brand : Palette.sheet))
      .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(on && !check ? .clear : Palette.rule))
      .contentShape(RoundedRectangle(cornerRadius: 7))
    }
    .buttonStyle(.tactile)
    .accessibilityAddTraits(on ? .isSelected : [])
  }
}

// Chips that wrap to the next line.
struct Flow: Layout {
  var spacing: CGFloat = 4
  func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
    let width = proposal.width ?? .infinity
    var x: CGFloat = 0, y: CGFloat = 0, line: CGFloat = 0, widest: CGFloat = 0
    for view in subviews {
      let size = view.sizeThatFits(.unspecified)
      if x > 0 && x + size.width > width {
        y += line + spacing
        x = 0
        line = 0
      }
      x += size.width + spacing
      line = max(line, size.height)
      widest = max(widest, x - spacing)
    }
    return CGSize(width: widest, height: y + line)
  }
  func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
    var x = bounds.minX, y = bounds.minY, line: CGFloat = 0
    for view in subviews {
      let size = view.sizeThatFits(.unspecified)
      if x > bounds.minX && x + size.width > bounds.maxX {
        y += line + spacing
        x = bounds.minX
        line = 0
      }
      view.place(at: CGPoint(x: x, y: y), proposal: .unspecified)
      x += size.width + spacing
      line = max(line, size.height)
    }
  }
}
