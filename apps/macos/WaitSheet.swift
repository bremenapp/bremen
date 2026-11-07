import SwiftUI

// One sheet for everything that waits for the user, in the composer's place: who
// asks, what, the choices by number, and one Answer. No choice is picked ahead of
// the user. Keys 1–9 choose, ↩ answers.

extension AppModel {
  // The role a waiting request came from: the one at work, since the Lead waits on
  // the role it called. A question in the thread is the Lead's.
  var askingRole: (name: String, symbol: RoleSymbol) {
    if let role = control?.requesting_role { return (role.name, role.symbol) }
    for entry in trunk.reversed() {
      if case .branch(let branch) = entry.value, branch.state == .now { return (branch.role, branch.symbol) }
    }
    return ("Lead", .compass)
  }
  var waitsForUser: Bool {
    guard let control else { return false }
    return control.pending != nil || (control.recovery != nil && control.running != true) || control.limit_question != nil
      || control.workspace_conflict != nil || !(control.question?.trimmingCharacters(in: .whitespacesAndNewlines) ?? "").isEmpty
  }
}

struct WaitSheet: View {
  let model: AppModel
  @State private var collapsed = false
  private var who: (name: String, symbol: RoleSymbol) { model.askingRole }
  private var key: String { "\(model.control?.pending?.id ?? 0)-\(model.control?.question ?? "")" }

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      Button {
        withAnimation(Motion.ease) { collapsed.toggle() }
      } label: {
        HStack(spacing: 9) {
          RoleTile(symbol: who.symbol, size: 22)
          Text(who.name).font(Typeface.text(14, .medium)).foregroundStyle(Palette.ink)
          if let more = model.control?.queued_requests, more > 0 {
            Text("+\(more)").font(Typeface.text(14)).foregroundStyle(Palette.fog)
          }
          Spacer()
          Image(systemName: "chevron.down").font(.system(size: 9, weight: .regular)).foregroundStyle(Palette.fog)
            .rotationEffect(.degrees(collapsed ? 180 : 0)).frame(width: 24, height: 24)
        }
        .padding(.horizontal, 10).contentShape(Rectangle())
      }
      .buttonStyle(.plain)
      .accessibilityLabel(collapsed ? "Show \(who.name)'s request" : "Hide \(who.name)'s request")
      if !collapsed { content.id(key) }
    }
    .padding(EdgeInsets(top: 14, leading: 8, bottom: 8, trailing: 8))
    .frame(maxWidth: .infinity, alignment: .leading)
    .background(
      RoundedRectangle(cornerRadius: 12).fill(Palette.card)
        .shadow(color: Palette.shade(light: 0.12, dark: 0.4), radius: 10, y: 6))
    .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Palette.rule))
    .onChange(of: key) { _, _ in collapsed = false }
  }

  @ViewBuilder private var content: some View {
    let control = model.control
    if let prompt = control?.pending, prompt.kind == "mcp_elicitation", let task = model.selected {
      ElicitationCard(detail: prompt.detail, respond: { model.action(.respondElicitation($0, $1)) },
        enabled: model.canAct, draft: model.elicitationDraft(task: task, prompt: prompt))
    } else if let prompt = control?.pending, ["codex_user_input", "claude_user_input"].contains(prompt.kind), let task = model.selected {
      UserInputCard(claude: prompt.kind == "claude_user_input", detail: prompt.detail, respond: { model.action(.respondElicitation($0, $1)) },
        enabled: model.canAct, draft: model.elicitationDraft(task: task, prompt: prompt))
    } else if let prompt = control?.pending, prompt.kind.contains("cleanup") {
      StopChoices(model: model, detail: prompt.detail, recovery: false)
    } else if control?.pending == nil, control?.recovery != nil, control?.running != true {
      StopChoices(model: model, detail: control?.recovery_detail ?? .null, recovery: true)
    } else if let prompt = control?.pending, prompt.kind != "mcp_elicitation" {
      ApprovalChoices(model: model, prompt: prompt)
    } else if control?.workspace_conflict != nil {
      OutsideChangesChoices(model: model)
    } else if let question = control?.limit_question {
      LimitCard(model: model, question: question).padding(10)
    } else if let question = control?.question {
      QuestionChoices(model: model, question: question, options: control?.question_options ?? [])
    }
  }
}

// Product decision: reserve at least one 22pt line plus 22pt padding for the
// question, up to 180pt with scrolling. Give it space before the preview.
struct SheetQuestion: View {
  let text: String
  private var words: some View {
    Text(verbatim: text).font(Typeface.text(16, .medium)).foregroundStyle(Palette.ink)
      .textSelection(.enabled).fixedSize(horizontal: false, vertical: true).frame(maxWidth: .infinity, minHeight: 22, alignment: .leading)
      .padding(EdgeInsets(top: 10, leading: 10, bottom: 12, trailing: 10))
  }
  var body: some View {
    ViewThatFits(in: .vertical) {
      words
      ScrollView { words }
    }
    .frame(minHeight: 44, maxHeight: 180)
    .fixedSize(horizontal: false, vertical: true)
    .layoutPriority(1)
  }
}

// A row on the sheet: its number key, its words and the Recommended tag.
struct ChoiceRow: View {
  let index: Int
  let title: String
  var note = ""
  var recommended = false
  let selected: Bool
  let action: () -> Void
  var body: some View {
    Button(action: action) {
      HStack(spacing: 12) {
        ChoiceKey(index: index, selected: selected)
        HStack(alignment: .firstTextBaseline, spacing: 10) {
          Text(verbatim: title).font(Typeface.text(14, .medium)).foregroundStyle(Palette.ink)
          if !note.isEmpty { Text(verbatim: note).font(Typeface.text(14)).foregroundStyle(Palette.quiet).lineLimit(2) }
        }
        Spacer(minLength: 8)
        if recommended { Text("Recommended").font(Typeface.text(12)).foregroundStyle(Palette.quiet) }
      }
      .padding(.horizontal, 10).frame(minHeight: 40)
      .background(RoundedRectangle(cornerRadius: 8).fill(selected ? Palette.soft : .clear))
      .contentShape(Rectangle())
    }
    .buttonStyle(.tactile(.row, radius: 8))
    .accessibilityAddTraits(selected ? .isSelected : [])
  }
}

private struct ChoiceKey: View {
  let index: Int
  let selected: Bool
  var body: some View {
    Text(String(index)).font(Typeface.text(12)).foregroundStyle(selected ? Palette.onBrand : Palette.quiet)
      .frame(width: 20, height: 20)
      .background(RoundedRectangle(cornerRadius: 5).fill(selected ? Palette.brand : .clear))
      .overlay { if !selected { RoundedRectangle(cornerRadius: 5).strokeBorder(Palette.rule) } }
  }
}

// The last row: the user's own words.
struct OwnAnswerRow: View {
  // Without choices to tell apart, the row has no number.
  let index: Int?
  let prompt: String
  @Binding var text: String
  var secret = false
  let submit: () -> Void
  @FocusState private var focused: Bool
  private var placeholder: Text { Text(prompt).foregroundStyle(Palette.fog) }
  var body: some View {
    HStack(spacing: 12) {
      if let index { ChoiceKey(index: index, selected: false) }
      Group {
        if secret {
          SecureField("", text: $text, prompt: placeholder)
        } else {
          TextField("", text: $text, prompt: placeholder, axis: .vertical).lineLimit(1...5)
        }
      }
      .textFieldStyle(.plain).font(Typeface.text(14)).focused($focused).onSubmit(submit)
    }
    .padding(.horizontal, 10).frame(minHeight: 40)
    .background(RoundedRectangle(cornerRadius: 8).fill(focused ? Palette.card : .clear))
    .overlay { if focused { RoundedRectangle(cornerRadius: 8).strokeBorder(Palette.ink, lineWidth: 1.5) } }
  }
}

// Skip, if there is one, and Answer.
struct SheetFooter: View {
  var skip: (() -> Void)? = nil
  var skipTitle = "Skip"
  var title = "Answer"
  let enabled: Bool
  let answer: () -> Void
  var body: some View {
    HStack(spacing: 14) {
      if let skip {
        Button(skipTitle, action: skip).buttonStyle(.tactile(.ghost)).font(Typeface.text(14)).foregroundStyle(Palette.quiet)
      }
      Spacer()
      Button(action: answer) {
        HStack(spacing: 8) {
          Text(title).font(Typeface.text(14, .medium))
          Image(systemName: "return").font(.system(size: 10)).opacity(0.6)
        }
        .foregroundStyle(enabled ? Palette.onBrand : Palette.ink.opacity(0.4))
        .padding(.horizontal, 12).frame(height: 30)
        .background(RoundedRectangle(cornerRadius: 8).fill(enabled ? Palette.brand : Palette.ink.opacity(0.1)))
      }
      .buttonStyle(.tactile(.solid, radius: 8)).disabled(!enabled)
      .keyboardShortcut(.return, modifiers: [])
    }
    .padding(EdgeInsets(top: 10, leading: 10, bottom: 2, trailing: 10))
    .overlay(alignment: .top) { Rectangle().fill(Palette.hair).frame(height: 1) }
    .padding(.top, 6)
  }
}

private struct SheetKeys: ViewModifier {
  let count: Int
  let choose: (Int) -> Void
  @FocusState private var focused: Bool
  func body(content: Content) -> some View {
    content.focusable().focusEffectDisabled().focused($focused)
      .onKeyPress(characters: .decimalDigits, phases: .down) { press in
        guard let number = Int(press.characters), number >= 1, number <= count else { return .ignored }
        choose(number - 1)
        return .handled
      }
      .onAppear { focused = true }
  }
}

private struct QuestionChoices: View {
  let model: AppModel
  let question: String
  let options: [QuestionOption]
  @State private var chosen: Int?
  @State private var typed = ""
  private var own: String { typed.trimmingCharacters(in: .whitespacesAndNewlines) }
  private var ready: Bool { model.canAct && (chosen != nil || !own.isEmpty) }
  // Use only the selected option's draft. With no selection, including while
  // typing an answer, show the first draft offered.
  private var draft: String? {
    if let chosen { return options[chosen].preview }
    return options.first { $0.preview != nil }?.preview
  }
  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      // Without choices this is the Lead's reply, already in the thread above.
      if !options.isEmpty { SheetQuestion(text: question) } else { Spacer().frame(height: 10) }
      if let draft, let root = model.workspace?.path {
        DraftPreview(root: root, path: draft).padding(.horizontal, 10).padding(.bottom, 10)
      }
      ForEach(Array(options.enumerated()), id: \.offset) { index, option in
        ChoiceRow(index: index + 1, title: option.label, note: option.description, recommended: option.recommended,
          selected: chosen == index) { chosen = index; typed = "" }
      }
      OwnAnswerRow(index: options.isEmpty ? nil : options.count + 1, prompt: "Type your own answer", text: $typed, submit: answer)
        .onChange(of: typed) { _, text in if !text.isEmpty { chosen = nil } }
      SheetFooter(skip: { model.answer(text: "Skip") }, enabled: ready, answer: answer)
    }
    .modifier(SheetKeys(count: options.count) { chosen = $0; typed = "" })
  }
  private func answer() {
    guard ready else { return }
    if let chosen { model.answer(options[chosen]) } else { model.answer(text: own) }
  }
}

private struct ApprovalChoices: View {
  let model: AppModel
  let prompt: ApprovalPrompt
  @State private var chosen: Int?
  @State private var typed = ""
  // The platform's own choices, or plain allow and deny when it gives none.
  private var titles: [String] { prompt.choices.isEmpty ? ["Allow", "Deny"] : prompt.choices.map(\.label) }
  // Words for the role go with the platform's plain decline, never a stop. A
  // permission request declines by granting nothing.
  private var decline: NativeApprovalChoice? {
    prompt.choices.first {
      $0.response["decision"].text == "decline" || ($0.response["behavior"].text == "deny" && !$0.response["interrupt"].flag)
        || $0.response["permissions"] == .object([:])
    }
  }
  // What a permission request would open up: each path with its kind of access.
  private var access: [(kind: String, target: String)] {
    let permissions = prompt.detail["params"]["permissions"]
    let files = permissions["fileSystem"] == .null ? permissions["file_system"] : permissions["fileSystem"]
    var lines = ["write", "read"].flatMap { kind in files[kind].items.map { (kind, $0.text) } }
    if permissions["network"] != .null { lines.append(("network", "")) }
    return lines
  }
  private var own: String { typed.trimmingCharacters(in: .whitespacesAndNewlines) }
  private var command: String? {
    [prompt.detail["params"]["command"].text, ApprovalPrompt.input(prompt.detail)["command"].text].first { !$0.isEmpty }
  }
  private var file: String? {
    [ApprovalPrompt.input(prompt.detail)["file_path"].text, prompt.detail["params"]["path"].text].first { !$0.isEmpty }
  }
  private var folder: String { (prompt.detail["params"]["cwd"].text as NSString).lastPathComponent }
  private var title: String {
    command != nil ? "Run a command" : file != nil ? "Change a file" : !access.isEmpty ? "Allow access" : "Allow this action?"
  }
  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      Text(title).font(Typeface.text(16, .medium)).foregroundStyle(Palette.ink).frame(height: 22)
        .padding(EdgeInsets(top: 10, leading: 10, bottom: 12, trailing: 10))
      if let reason = ApprovalPrompt.reason(prompt.detail) {
        Text(verbatim: reason).font(Typeface.text(14)).foregroundStyle(Palette.quiet)
          .fixedSize(horizontal: false, vertical: true).padding(EdgeInsets(top: 0, leading: 10, bottom: 10, trailing: 10))
      }
      block.padding(.horizontal, 10).padding(.bottom, 10)
      ForEach(Array(titles.enumerated()), id: \.offset) { index, title in
        ChoiceRow(index: index + 1, title: title, selected: chosen == index) { chosen = index }
      }
      if decline != nil {
        OwnAnswerRow(index: titles.count + 1, prompt: "Tell \(model.askingRole.name) what to do instead", text: $typed, submit: answer)
          .onChange(of: typed) { _, text in if !text.isEmpty { chosen = nil } }
      }
      SheetFooter(enabled: model.canAct && (chosen != nil || !own.isEmpty), answer: answer)
    }
    .modifier(SheetKeys(count: titles.count) { chosen = $0; typed = "" })
  }
  private func answer() {
    if let decline, !own.isEmpty { return model.action(.respondNative(decline.response, instructions: own)) }
    guard let chosen else { return }
    if prompt.choices.isEmpty {
      model.action(.respond(chosen == 0))
    } else {
      model.action(.respondNative(prompt.choices[chosen].response))
    }
  }
  private var block: some View {
    let text = command ?? file ?? prompt.detail.pretty
    return VStack(alignment: .leading, spacing: 4) {
      if command == nil, file == nil, !access.isEmpty {
        ForEach(Array(access.enumerated()), id: \.offset) { _, line in
          HStack(alignment: .firstTextBaseline, spacing: 7) {
            Text(verbatim: line.kind).foregroundStyle(Palette.fog)
            Text(verbatim: line.target).foregroundStyle(Palette.ink).lineLimit(2).truncationMode(.middle).textSelection(.enabled)
          }
        }
      } else {
        HStack(alignment: .firstTextBaseline, spacing: 7) {
          if command != nil, !folder.isEmpty { Text(verbatim: folder + " $").foregroundStyle(Palette.fog) }
          Text(verbatim: text).foregroundStyle(Palette.ink).lineLimit(6).textSelection(.enabled)
        }
      }
    }
    .font(Typeface.mono(12.5)).padding(.horizontal, 12).padding(.vertical, 11)
    .frame(maxWidth: .infinity, alignment: .leading)
    .background(RoundedRectangle(cornerRadius: 8).fill(Palette.soft))
  }
}

// A run that may still be writing: what was seen running and whether it stopped.
// A blocked recovery has one way on, stopping what is left and checking again.
private struct StopChoices: View {
  let model: AppModel
  let detail: JSON
  let recovery: Bool
  @State private var chosen: Int?
  private var targets: [JSON] { detail["targets"].items }
  private var titles: [String] { recovery ? ["Stop and check"] : ["It stopped", "Not sure"] }
  private var title: String {
    if recovery { return "The last run may still be running" }
    return targets.count > 1 ? "Did these commands stop?" : "Did this command stop?"
  }
  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      Text(title).font(Typeface.text(16, .medium)).foregroundStyle(Palette.ink).frame(height: 22)
        .padding(EdgeInsets(top: 10, leading: 10, bottom: 12, trailing: 10))
        .tip("Files a run still writes could mix with the next one.")
      // Product decision: up to two records show whole; more scroll within 150pt,
      // so the choices stay in view.
      Group {
        if targets.count > 2 {
          ScrollView { records }.frame(height: 150)
        } else {
          records
        }
      }
      .padding(.horizontal, 10).padding(.bottom, 10)
      ForEach(Array(titles.enumerated()), id: \.offset) { index, title in
        ChoiceRow(index: index + 1, title: title, selected: chosen == index) { chosen = index }
      }
      SheetFooter(enabled: model.canAct && chosen != nil, answer: answer)
    }
    .modifier(SheetKeys(count: titles.count) { chosen = $0 })
  }
  private func answer() {
    guard let chosen else { return }
    model.action(recovery ? .recover : .respond(chosen == 0))
  }
  private var records: some View {
    VStack(alignment: .leading, spacing: 6) {
      if targets.isEmpty { record(command: "", directory: "", truncated: false, reference: nil) }
      ForEach(Array(targets.enumerated()), id: \.offset) { _, target in
        record(command: target["command"].text, directory: target["working_directory"].text, truncated: target["truncated"].flag,
          reference: ApprovalPrompt.cleanupReferences(.array([target])).first)
      }
      if detail["targets_omitted"].flag {
        Text("More commands aren't shown. See the task history.").font(Typeface.text(12)).foregroundStyle(Palette.quiet)
      }
    }
  }
  // A recorded command opens its record; the folder alone stands for where it ran.
  private func record(command: String, directory: String, truncated: Bool, reference: TimelineReference?) -> some View {
    let folder = (directory as NSString).lastPathComponent
    let block = HStack(alignment: .firstTextBaseline, spacing: 7) {
      if !folder.isEmpty { Text(verbatim: folder + " $").foregroundStyle(Palette.fog) }
      Text(verbatim: command.isEmpty ? "Not recorded" : truncated ? command + " …" : command)
        .foregroundStyle(command.isEmpty ? Palette.fog : Palette.ink).lineLimit(3).textSelection(.enabled)
    }
    .font(Typeface.mono(12.5)).padding(.horizontal, 12).padding(.vertical, 11)
    .frame(maxWidth: .infinity, alignment: .leading)
    .background(RoundedRectangle(cornerRadius: 8).fill(Palette.soft))
    .help(directory)
    return Group {
      if let reference {
        Button { model.inspect(reference) } label: { block }
          .buttonStyle(.tactile(.row, radius: 8)).accessibilityHint("Opens the record")
      } else {
        block
      }
    }
  }
}

// Files changed outside the task since its last checkpoint. The Changes panel
// shows them; using them keeps queued messages for the next run.
private struct OutsideChangesChoices: View {
  let model: AppModel
  @State private var chosen: Int?
  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      Text("Files changed outside this task").font(Typeface.text(16, .medium)).foregroundStyle(Palette.ink).frame(height: 22)
        .padding(EdgeInsets(top: 10, leading: 10, bottom: 12, trailing: 10))
        .tip("Queued messages stay; Resume sends them when you're ready.")
      ChoiceRow(index: 1, title: "Use current files", selected: chosen == 0) { chosen = 0 }
      SheetFooter(enabled: model.canAct && model.control?.running != true && chosen != nil) { model.action(.reconcileWorkspace) }
    }
    .modifier(SheetKeys(count: 1) { chosen = $0 })
  }
}

extension ApprovalPrompt {
  // A Claude tool's input: under params in can_use_tool requests, at the top in older records.
  static func input(_ detail: JSON) -> JSON {
    detail["params"]["input"] == .null ? detail["input"] : detail["params"]["input"]
  }
  static func reason(_ detail: JSON) -> String? {
    let reason = [detail["params"]["reason"].text, input(detail)["description"].text].first { !$0.isEmpty }
    // Claude runs sandboxed Bash without asking, so its Bash approvals are retries outside the sandbox.
    guard input(detail)["dangerouslyDisableSandbox"].flag else { return reason }
    return ["Runs outside Claude Code's sandbox.", reason].compactMap { $0 }.joined(separator: " ")
  }
}

// When the Lead stops: its tile, what happened and the one thing to do.
struct LeadStopRow: View {
  let model: AppModel
  private var task: TaskRow? { model.taskRows.first { $0.id == model.selected } }
  private var waitingUntil: Int64? {
    model.control?.waiting_until ?? (model.control?.limit_question?.waiting == true ? model.control?.limit_question?.resets_ms : nil)
  }
  private var provider: String? { model.control?.limit_question?.model.provider ?? model.chatModel?.provider }
  private var providerName: String { provider.map(ProviderDirectory.name) ?? "Lead" }
  var body: some View {
    content.task(id: "\(String(describing: model.selected))-\(String(describing: task?.status?.kind))-\(String(describing: model.creation?.state))") {
      if let selected = model.selected, task?.prepared == false || task?.status?.kind == .stopped { model.loadWorkspaceRetry(selected) }
    }
  }
  @ViewBuilder private var content: some View {
    if model.creation?.active == true, model.retryingTask == model.selected {
      row {
        Spinner(size: 10.5, color: Palette.quiet)
        Text("Creating a worktree")
      } action: {
        Button("Stop", action: model.cancelCreation).buttonStyle(.tactile(.ghost)).font(Typeface.text(14, .medium)).foregroundStyle(Palette.ink)
      }
    } else if let retry = model.workspaceRetry, retry.task == model.selected {
      row {
        ProblemMark(size: 11)
        VStack(alignment: .leading, spacing: 2) {
          Text("Couldn't create a worktree")
          WorkspaceRetryNote(retry: retry.info)
        }
      } action: {
        Button("Try again", action: model.retryWorkspace).buttonStyle(.tactile(.ghost)).font(Typeface.text(14, .medium)).foregroundStyle(Palette.ink)
          .disabled(model.busy)
      }
    } else if model.control?.retrying_connection == true {
      row {
        Image(systemName: "wifi.slash").font(.system(size: 11))
        Text("Connection lost")
      } action: {
        TimelineView(.periodic(from: .now, by: 1)) { context in
          Text(retryText(context.date)).font(Typeface.text(14)).monospacedDigit().foregroundStyle(Palette.quiet)
        }
      }
    } else if let until = waitingUntil {
      row {
        if let provider { ProviderMark(provider: provider, size: 6) }
        Text(providerName + " limit")
      } action: {
        TimelineView(.periodic(from: .now, by: 30)) { context in
          HStack(spacing: 6) {
            Glyph(kind: .clock, size: 12)
            Text(Countdown.text(until, now: context.date))
          }
          .font(Typeface.text(14)).monospacedDigit().foregroundStyle(Palette.quiet)
        }
      }
    } else if model.control?.running == true || model.waitsForUser {
      EmptyView()
    } else if model.control?.lead_stop_reason == .signedOut {
      row {
        ProblemMark(size: 11)
        if let provider { ProviderMark(provider: provider, size: 6) }
        Text(providerName + " signed out")
      } action: {
        Button("Reconnect") { if let provider { model.beginConnection(ProviderDirectory.info(provider)?.provider ?? provider) } }
          .buttonStyle(.tactile(.ghost)).font(Typeface.text(14, .medium)).foregroundStyle(Palette.ink)
      }
    } else if model.control?.lead_stop_reason == .disconnected {
      row {
        Image(systemName: "wifi.slash").font(.system(size: 11))
        Text("Connection lost")
      } action: { button("Try again") }
    } else if task?.status?.kind == .stopped, task?.status?.reason == .error {
      row {
        ProblemMark(size: 11)
        Text(verbatim: task?.status?.detail ?? "Lead stopped on an error").lineLimit(2)
      } action: { button("Try again") }
    } else if model.control?.can_resume == true || model.control?.can_run == true {
      row {
        Image(systemName: "pause.fill").font(.system(size: 9))
        Text("Stopped")
      } action: { button("Resume") }
    }
  }
  private func retryText(_ now: Date) -> String {
    guard let at = model.control?.connection_retry_at_ms, Double(at) / 1000 > now.timeIntervalSince1970 else { return "Trying again" }
    return "Trying again in " + Clock.format(at - Int64(now.timeIntervalSince1970 * 1000))
  }
  private func button(_ title: String) -> some View {
    Button(title) { model.action(model.control?.can_resume == true ? .resume : .run) }.buttonStyle(.tactile(.ghost))
      .font(Typeface.text(14, .medium)).foregroundStyle(Palette.ink).disabled(!model.canAct)
  }
  private func row<Line: View, Action: View>(@ViewBuilder _ line: () -> Line, @ViewBuilder action: () -> Action) -> some View {
    HStack(spacing: 14) {
      RoleTile(symbol: .compass, size: 28)
      HStack(spacing: 8) { line() }.font(Typeface.text(14)).foregroundStyle(Palette.ink)
      Spacer(minLength: 8)
      action()
    }
    .frame(minHeight: 36)
  }
}

// What a checkout retry keeps and where it starts, shown before the user agrees.
struct WorkspaceRetryNote: View {
  let retry: WorkspaceRetryInfoData.Retry
  var body: some View {
    Text((retry.preserved_path.map { "Keeps \($0). " } ?? "") + "Starts from \(retry.checkout_commit.prefix(7)).")
      .font(Typeface.text(12)).foregroundStyle(Palette.quiet).lineLimit(2).truncationMode(.middle).textSelection(.enabled)
  }
}

// Servers a role started keep running after it finishes, so they stay on the strip with a Stop.
struct ServerStrip: View {
  let model: AppModel
  // Product decision: read every five seconds while a task runs or a server is up.
  private static let interval = Duration.seconds(5)
  var body: some View {
    VStack(spacing: 0) {
      ForEach(Array(model.servers.enumerated()), id: \.offset) { _, server in
        HStack(spacing: 10) {
          RoleTile(symbol: server.role?.symbol ?? .code, size: 22)
          Text(server.role?.name ?? "Server").font(Typeface.text(14, .medium)).foregroundStyle(Palette.ink).frame(width: 92, alignment: .leading)
          Text(server.endpoints.map { "\($0.address):\($0.port)" }.joined(separator: ", "))
            .font(Typeface.text(14)).foregroundStyle(Palette.quiet).lineLimit(1).textSelection(.enabled)
          Spacer()
          Button("Stop") { model.stopServer(server) }.buttonStyle(.tactile(.ghost)).font(Typeface.text(12, .medium)).foregroundStyle(Palette.ink)
        }
        .frame(height: 30)
      }
    }
    .task(id: model.selected) {
      model.servers = []
      while !Task.isCancelled {
        if model.control?.running == true || !model.servers.isEmpty { model.loadServers() }
        try? await Task.sleep(for: Self.interval)
      }
    }
  }
}
