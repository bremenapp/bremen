import SwiftUI

// The usage-limit question (the Limit card board): the role and model that hit
// a cap and its windows against the saved ceilings. Waiting for the reset is
// the default while the app runs; the card offers what else the user can do:
// continue once usage is back, switch account or model, or continue to 100% at
// a Bremen cap. The composer's stop button stops the task.
struct LimitCard: View {
  let model: AppModel
  let question: LimitQuestion

  private enum Pick: Equatable {
    case continueTo100, wait
    case other(ModelIdentity)
  }
  @State private var pick: Pick?
  @State private var effort: Effort?

  private var usage: ProviderUsage? {
    model.usage(for: question.model)
  }
  private var hit: ProviderUsage.Window? {
    usage?.windows.first { $0.window == question.window }
  }
  private var others: [ModelCapability] { question.models.filter { $0.model != question.model } }
  // The wait is running in this app session; after a relaunch it is only saved.
  private var waitingNow: Bool { question.waiting && model.control?.waiting_until != nil }
  // The latest reading shows room in the window that ran out.
  private var available: Bool {
    guard let used = hit?.used_percent else { return false }
    let cap = question.window.flatMap {
      model.cap(provider: question.model.provider, account: question.model.account, window: $0)
    }
    return used < (question.can_continue ? (cap ?? 100) : 100)
  }
  // Another account of the same provider is on offer, not only other models.
  private var otherAccounts: Bool {
    question.models.contains {
      $0.model.provider == question.model.provider && $0.model.account != question.model.account
    }
  }
  private var chosenOther: ModelCapability? {
    guard case .other(let identity) = pick else { return nil }
    return others.first { $0.model == identity }
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      header.padding(EdgeInsets(top: 14, leading: 14, bottom: 12, trailing: 14))
      VStack(spacing: 0) {
        if question.can_continue && !available {
          option(.continueTo100, "Continue to 100% for this task", detail: hit?.used_percent.map { "Current usage \(Int($0.rounded()))%" }) {
            if let used = hit?.used_percent {
              Text("\(Int(used.rounded())) → 100%").font(Typeface.mono(11.5)).foregroundStyle(Palette.fog)
            }
          }
        }
        if !waitingNow && !available {
          option(.wait, "Wait for reset", detail: "Resets at \(Stamp.time(question.resets_ms))") {
            Text(Stamp.time(question.resets_ms)).font(Typeface.text(11.5)).monospacedDigit().foregroundStyle(Palette.fog)
          }
        }
        if !others.isEmpty { otherModels }
      }
      footer
    }
    .padding(-14)
    .onChange(of: question) { _, _ in
      pick = nil
      effort = nil
    }
  }

  // What happens now: waiting, usage back, or paused for the user.
  private var status: some View {
    HStack(spacing: 8) {
      if available {
        Image(systemName: "checkmark.circle").font(.system(size: 12)).foregroundStyle(Palette.brand)
        Text("Usage is available again").font(Typeface.text(12.5, .medium)).foregroundStyle(Palette.black)
      } else if waitingNow {
        Image(systemName: "clock").font(.system(size: 12)).foregroundStyle(Palette.fog)
          .accessibilityHidden(true)
        Text("Waiting for the reset at \(Text(Stamp.time(question.resets_ms)).monospacedDigit())")
          .font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
        Text("Continues on its own").font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
      } else {
        Text("Paused at the limit").font(Typeface.text(12.5)).foregroundStyle(Palette.ink)
      }
      Spacer(minLength: 4)
      if let usage { UsageRefreshButton(model: model, usages: [usage]) }
    }
  }

  private var header: some View {
    let role = model.roleLabel(question.role)
    return VStack(alignment: .leading, spacing: 10) {
      HStack(spacing: 8) {
        Image(systemName: "gauge.with.dots.needle.67percent").font(.system(size: 13))
          .foregroundStyle(Palette.black)
        if let symbol = role.symbol { RoleMark(symbol: symbol, size: 15) }
        Text(role.name).font(Typeface.text(13, .semibold)).foregroundStyle(Palette.black)
        ProviderMark(provider: question.model.provider, size: 6)
        Text(question.model.model).font(Typeface.text(11.5)).monospacedDigit().foregroundStyle(Palette.fog)
        Spacer()
        if let window = question.window, let cap = model.cap(provider: question.model.provider, account: question.model.account, window: window) {
          // Red only when this window passed the saved cap; a provider-side limit
          // can stop work before it.
          let over = (hit?.used_percent).map { $0 >= cap } ?? false
          Text("Cap \(Int(cap.rounded()))%").font(Typeface.mono(11.5))
            .foregroundStyle(over ? Palette.red : Palette.fog)
        }
      }
      if !question.reason.isEmpty {
        Text(question.reason).font(Typeface.text(12)).foregroundStyle(Palette.ink)
          .fixedSize(horizontal: false, vertical: true)
      }
      status
      // Windows the provider reported no usage for say nothing about this limit.
      ForEach(
        (usage?.windows ?? []).filter { $0.used_percent != nil || $0.window == question.window },
        id: \.window
      ) { window in meter(window) }
    }
  }

  private func meter(_ window: ProviderUsage.Window) -> some View {
    let cap = model.cap(provider: question.model.provider, account: question.model.account, window: window.window)
    let used = window.used_percent
    let over = used.flatMap { used in cap.map { used >= $0 } } ?? false
    return HStack(spacing: 10) {
      Text(UsageWindowLabel.text(window)).font(Typeface.text(12)).foregroundStyle(Palette.fog)
        .lineLimit(1).frame(width: 30, alignment: .leading)
      GeometryReader { geo in
        ZStack(alignment: .leading) {
          Capsule().fill(Palette.soft).frame(height: 6)
          if let used {
            Capsule().fill(over ? Palette.red : Palette.ink)
              .frame(width: geo.size.width * min(max(used, 0), 100) / 100, height: 6)
          }
          if let cap {
            RoundedRectangle(cornerRadius: 1).fill(Palette.red).frame(width: 2, height: 14)
              .offset(x: geo.size.width * min(max(cap, 0), 100) / 100 - 1)
          }
        }
        .frame(maxHeight: .infinity)
      }
      .frame(height: 14)
      Text(used.map { "\(Int($0.rounded()))%" } ?? "Unknown").font(Typeface.mono(11.5))
        .foregroundStyle(over ? Palette.red : Palette.ink).frame(width: 40, alignment: .trailing)
    }
    .accessibilityElement(children: .combine)
  }

  private func option<Trailing: View>(
    _ value: Pick, _ title: String, detail: String? = nil, @ViewBuilder trailing: () -> Trailing
  ) -> some View {
    let on = pick == value
    return Button {
      pick = value
    } label: {
      HStack(spacing: 12) {
        Radio(on: on)
        Text(title).font(Typeface.text(13, .semibold)).foregroundStyle(Palette.black)
        Spacer()
        trailing()
      }
      .padding(.horizontal, 14).frame(minHeight: 42)
      .background(on ? Palette.paper : Palette.sheet)
      .contentShape(Rectangle())
    }
    .buttonStyle(.tactile)
    .overlay(alignment: .top) { Rectangle().fill(Palette.rule).frame(height: 1) }
    .accessibilityElement(children: .ignore)
    .accessibilityLabel([title, detail].compactMap { $0 }.joined(separator: ", "))
    .accessibilityValue(on ? "Selected" : "Not selected")
    .accessibilityAddTraits(.isButton)
    .accessibilityAddTraits(on ? .isSelected : [])
  }

  private var otherModels: some View {
    let on: Bool = if case .other = pick { true } else { false }
    return VStack(alignment: .leading, spacing: 4) {
      HStack(spacing: 12) {
        Radio(on: on)
        Text(otherAccounts ? "Switch account or model" : "Switch model").font(Typeface.text(13, .semibold))
          .foregroundStyle(Palette.black)
      }
      ForEach(others, id: \.model) { capability in
        Button {
          pick = .other(capability.model)
          effort = Self.keep(question.effort, for: capability)
        } label: {
          HStack(spacing: 8) {
            ProviderMark(provider: capability.model.provider, size: 7)
            Text(capability.model.model).font(Typeface.text(12)).monospacedDigit()
              .foregroundStyle(pick == .other(capability.model) ? Palette.black : Palette.ink)
            if let account = ModelChoices.accountLabel(capability.model, in: question.models) {
              Text("· \(account)").font(Typeface.text(12)).foregroundStyle(Palette.fog)
            }
            Spacer()
            if let hot = hottest(capability.model) {
              Text(hot).font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
            }
          }
          .padding(.horizontal, 8).frame(height: 26)
          .background(
            RoundedRectangle(cornerRadius: 5).fill(
              pick == .other(capability.model) ? Palette.soft : Color.clear))
          .contentShape(Rectangle())
        }
        .buttonStyle(.tactile)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel([ProviderDirectory.name(capability.model.provider), capability.model.model, ModelChoices.accountLabel(capability.model, in: question.models), hottest(capability.model)]
          .compactMap { $0 }.joined(separator: ", "))
        .accessibilityValue(pick == .other(capability.model) ? "Selected" : "Not selected")
        .accessibilityAddTraits(.isButton)
        .accessibilityAddTraits(pick == .other(capability.model) ? .isSelected : [])
      }
      .padding(.leading, 30)
      if let chosen = chosenOther, case .levels(let values) = chosen.effort {
        HStack(spacing: 8) {
          Text("effort").font(Typeface.text(11.5, .semibold)).foregroundStyle(Palette.black)
          Chooser(width: 180) {
            [ChoiceSection(choices: values.map { value in
              Choice(id: value, title: value, selected: effort == .level(value)) { effort = .level(value) }
            })]
          } label: {
            HStack(spacing: 6) {
              Text(EffortText.text(effort) ?? "Choose").font(Typeface.text(12)).monospacedDigit()
                .foregroundStyle(effort == nil ? Palette.fog : Palette.black)
              Image(systemName: "chevron.up.chevron.down").font(.system(size: 9, weight: .semibold))
                .foregroundStyle(Palette.fog)
            }
            .padding(.horizontal, 9).frame(height: 26)
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Palette.rule))
            .contentShape(Rectangle())
          }
          .fixedSize()
          if effort == nil {
            Text("Choose an effort this model supports").font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
          }
        }
        .padding(.leading, 38).padding(.top, 2)
      }
    }
    .padding(.horizontal, 14).padding(.vertical, 10)
    .background(on ? Palette.paper : Palette.sheet)
    .overlay(alignment: .top) { Rectangle().fill(Palette.rule).frame(height: 1) }
  }

  private var footer: some View {
    HStack(spacing: 8) {
      Text("Your saved cap stays the same").font(Typeface.text(11.5)).foregroundStyle(Palette.fog)
      Spacer()
      Button(action: answer) {
        Text(actionTitle).font(Typeface.text(12.5, .semibold)).foregroundStyle(Palette.onBrand)
          .padding(.horizontal, 12).frame(height: 30)
          .background(RoundedRectangle(cornerRadius: 6).fill(Palette.brand))
          .opacity(ready ? 1 : 0.35)
      }
      .buttonStyle(.tactile(.solid, radius: 8)).disabled(!ready || !model.canAct)
      .accessibilityLabel(actionTitle)
    }
    .padding(.horizontal, 14).padding(.vertical, 10)
    .overlay(alignment: .top) { Rectangle().fill(Palette.rule).frame(height: 1) }
  }

  private var actionTitle: String {
    switch pick {
    case .continueTo100: "Continue to 100%"
    case .wait: "Wait"
    case .other: "Continue with this model"
    case nil: available ? "Continue" : "Choose one"
    }
  }

  private var ready: Bool {
    switch pick {
    case nil: available
    case .wait: !waitingNow
    case .other:
      if case .levels = chosenOther?.effort { effort != nil } else { true }
    default: true
    }
  }

  private func answer() {
    switch pick {
    case .continueTo100: model.action(.answerLimit(.continueTo100))
    case .wait: model.action(.answerLimit(.wait))
    case .other(let identity):
      let value: Effort? = if case .modelDefined = chosenOther?.effort { .modelDefined } else { effort }
      model.action(.answerLimit(.switchModel(identity, effort: value)))
    case nil: if available { model.action(.answerLimit(.retry)) }
    }
  }

  // The current effort carries over only when the new model offers it.
  private static func keep(_ effort: Effort?, for capability: ModelCapability) -> Effort? {
    switch capability.effort {
    case .modelDefined: return .modelDefined
    case .levels(let values):
      if case .level(let value) = effort, values.contains(value) { return effort }
      return nil
    }
  }

  private func hottest(_ identity: ModelIdentity) -> String? {
    guard let usage = model.usage(for: identity),
      let top = usage.windows.max(by: { ($0.used_percent ?? -1) < ($1.used_percent ?? -1) }),
      let used = top.used_percent
    else { return nil }
    return "\(UsageWindowLabel.text(top)) \(Int(used.rounded()))%"
  }
}

private struct Radio: View {
  let on: Bool
  var body: some View {
    Circle().strokeBorder(on ? Palette.brand : Palette.fog, lineWidth: on ? 5 : 1.5)
      .frame(width: 16, height: 16)
  }
}
