import SwiftUI

// Every pick opens this popover instead of a system menu: an optional filter,
// sections of rows, and the current row on the selection fill with an ink
// check. ↑↓ move, ↩ picks, esc closes. Action menus (…) and right-click
// menus stay system menus.

struct Choice: Identifiable {
  let id: String
  let title: String
  // Quiet text at the end of the row: a commit age, a path, a reason.
  var detail: String? = nil
  // A small tag after the title, such as "default".
  var tag: String? = nil
  var mono = false
  // A provider dot before the title.
  var provider: String? = nil
  var selected = false
  // Bremen's recommendation is brass.
  var recommended = false
  // A row shown but not pickable; the detail says why.
  var enabled = true
  // A taller row in bold, for a short list of big choices such as teams.
  var strong = false
  // The Lead's tile before the title.
  var lead = false
  let pick: @MainActor () -> Void
}

struct ChoiceSection: Identifiable {
  var id: String { title ?? choices.first?.id ?? "" }
  var title: String? = nil
  let choices: [Choice]
}

// A button that opens the chooser under itself.
struct Chooser<Label: View>: View {
  var width: CGFloat = 260
  var style: Tactile = .tactile
  // A filter field appears once the list is long enough to need one.
  var filterPrompt = "Filter"
  var emptyMessage = "No options available"
  let sections: @MainActor () -> [ChoiceSection]
  @ViewBuilder let label: Label
  @State private var open = false

  var body: some View {
    Button { open.toggle() } label: { label }
      .buttonStyle(style)
      .popover(isPresented: $open, arrowEdge: .bottom) {
        ChoiceList(sections: sections(), width: width, filterPrompt: filterPrompt, emptyMessage: emptyMessage) { open = false }
      }
  }
}

struct ChoiceList: View {
  let sections: [ChoiceSection]
  var width: CGFloat = 260
  var filterPrompt = "Filter"
  var emptyMessage = "No options available"
  let close: () -> Void
  @State private var query = ""
  @State private var active: String?
  @FocusState private var focused: Bool

  private static let filterFrom = 8
  private var filters: Bool { sections.reduce(0) { $0 + $1.choices.count } >= Self.filterFrom }

  private var shown: [ChoiceSection] {
    let words = query.trimmingCharacters(in: .whitespaces).lowercased()
    guard !words.isEmpty else { return sections }
    return sections.compactMap { section in
      let kept = section.choices.filter { $0.title.lowercased().contains(words) }
      return kept.isEmpty ? nil : ChoiceSection(title: section.title, choices: kept)
    }
  }
  private var pickable: [Choice] { shown.flatMap(\.choices).filter(\.enabled) }

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      if filters {
        HStack(spacing: 8) {
          Image(systemName: "magnifyingglass").font(.system(size: 11)).foregroundStyle(Palette.fog)
          TextField(filterPrompt, text: $query).textFieldStyle(.plain).font(Typeface.text(12.5))
            .focused($focused).onSubmit(pickActive)
        }
        .padding(.horizontal, 10).frame(height: 30)
        .background(RoundedRectangle(cornerRadius: 8).fill(Palette.soft))
        .padding(.bottom, 4)
      }
      ScrollView {
        VStack(alignment: .leading, spacing: 1) {
          ForEach(Array(shown.enumerated()), id: \.element.id) { index, section in
            if let title = section.title {
              Text(title).font(Typeface.text(11, .medium)).foregroundStyle(Palette.fog)
                .padding(.horizontal, 10).padding(.top, 8).padding(.bottom, 3)
            } else if index > 0 {
              // Untitled groups, such as Let Lead choose and the teams, part with a rule.
              Rectangle().fill(Palette.rule).frame(height: 1).padding(.horizontal, 4).padding(.top, 7).padding(.bottom, 6)
            }
            ForEach(section.choices) { choice in row(choice) }
          }
          if shown.isEmpty {
            Text(query.isEmpty ? emptyMessage : "No matches").font(Typeface.text(12)).foregroundStyle(Palette.fog)
              .fixedSize(horizontal: false, vertical: true).padding(10)
          }
        }
      }
      .scrollBounceBehavior(.basedOnSize)
      .frame(maxHeight: 360)
      .fixedSize(horizontal: false, vertical: true)
    }
    .padding(6)
    .frame(width: width)
    .background(Palette.card)
    // Without a filter the list itself takes the keys.
    .focusable(!filters)
    .focused($focused)
    .focusEffectDisabled()
    .onKeyPress(.downArrow) { move(1) }
    .onKeyPress(.upArrow) { move(-1) }
    .onKeyPress(.return) {
      pickActive()
      return .handled
    }
    .onExitCommand(perform: close)
    .onAppear {
      active = pickable.first(where: \.selected)?.id ?? pickable.first?.id
      focused = true
    }
    .onChange(of: query) { _, _ in active = pickable.first?.id }
  }

  private func row(_ choice: Choice) -> some View {
    let on = active == choice.id
    return Button {
      choice.pick()
      close()
    } label: {
      HStack(spacing: 8) {
        if choice.lead { RoleTile(symbol: .compass, size: 22) }
        if let provider = choice.provider { ProviderMark(provider: provider, size: 6) }
        Text(choice.title)
          .font(choice.mono ? Typeface.mono(12) : Typeface.text(choice.strong ? 13 : 12.5, choice.strong ? .semibold : .regular))
          .foregroundStyle(choice.recommended ? Palette.brass : Palette.ink)
          .lineLimit(1).truncationMode(.middle)
        if let tag = choice.tag {
          Text(tag).font(Typeface.text(10.5)).foregroundStyle(Palette.fog)
            .padding(.horizontal, 5).frame(height: 16)
            .background(RoundedRectangle(cornerRadius: 4).fill(Palette.soft))
            .fixedSize()
        }
        Spacer(minLength: 8)
        if let detail = choice.detail {
          Text(detail).font(Typeface.text(11.5)).foregroundStyle(Palette.fog).lineLimit(1)
        }
        Image(systemName: "checkmark").font(.system(size: 10, weight: .semibold)).foregroundStyle(Palette.ink)
          .frame(width: 12).opacity(choice.selected ? 1 : 0).accessibilityHidden(true)
      }
      .padding(.horizontal, 10).frame(height: choice.strong || choice.lead ? 38 : 28)
      .background(RoundedRectangle(cornerRadius: 7).fill(on ? Palette.soft : .clear))
      .contentShape(Rectangle())
    }
    .buttonStyle(.tactile)
    .disabled(!choice.enabled)
    .opacity(choice.enabled ? 1 : 0.45)
    .onHover { if $0 && choice.enabled { active = choice.id } }
    .accessibilityAddTraits(choice.selected ? .isSelected : [])
  }

  private func move(_ step: Int) -> KeyPress.Result {
    let ids = pickable.map(\.id)
    guard !ids.isEmpty else { return .ignored }
    let index = active.flatMap { ids.firstIndex(of: $0) } ?? (step > 0 ? -1 : ids.count)
    active = ids[(index + step + ids.count) % ids.count]
    return .handled
  }
  private func pickActive() {
    guard let choice = pickable.first(where: { $0.id == active }) else { return }
    choice.pick()
    close()
  }
}

// Models grouped by provider and account, in the order every model list uses.
extension ModelIdentity {
  // The CLI's ID as people say it: claude-opus-5-5 is Opus 5.5, gpt-6.1-sol is GPT-6.1 Sol.
  static func title(_ id: String) -> String {
    let parts = id.split(separator: "-").map(String.init)
    switch parts.first {
    case "claude" where parts.count > 2: return "\(parts[1].capitalized) \(parts[2...].joined(separator: "."))"
    case "gpt" where parts.count > 2: return "GPT-\(parts[1]) \(parts[2...].map(\.capitalized).joined(separator: " "))"
    default: return id
    }
  }
  var title: String { Self.title(model) }
}

enum ModelChoices {
  static func sections(
    _ capabilities: [ModelCapability], checked: ModelIdentity?, choose: @escaping @MainActor (ModelCapability) -> Void
  ) -> [ChoiceSection] {
    var keys: [(String, String)] = []
    for capability in capabilities
    where !keys.contains(where: { $0 == (capability.model.provider, capability.model.account) }) {
      keys.append((capability.model.provider, capability.model.account))
    }
    keys.sort { (ProviderDirectory.modelOrder($0.0), $0.1) < (ProviderDirectory.modelOrder($1.0), $1.1) }
    return keys.map { provider, account in
      let items = capabilities.filter { $0.model.provider == provider && $0.model.account == account }
      let several = keys.filter { $0.0 == provider }.count > 1
      let label = items.first?.account_label ?? "Default"
      let name = ProviderDirectory.name(provider)
      return ChoiceSection(
        title: several ? "\(name) · \(label)" : name,
        choices: items.map { capability in
          Choice(
            id: "\(provider)/\(account)/\(capability.model.model)", title: capability.model.title,
            provider: provider, selected: checked == capability.model
          ) { choose(capability) }
        })
    }
  }

  // The account a model runs on, when its provider has more than one.
  static func accountLabel(_ model: ModelIdentity, in capabilities: [ModelCapability]) -> String? {
    let accounts = Set(capabilities.filter { $0.model.provider == model.provider }.map(\.model.account))
    guard accounts.count > 1 else { return nil }
    return capabilities.first { $0.model == model }?.account_label ?? "Default"
  }
}
