import AppKit
import SwiftUI

@MainActor
final class AppModel: ObservableObject {
  @Published var trash: TrashReply?
  @Published var storage: StorageStatus?
  @Published var browsingHistory = false
  @Published var historyHasMore = false
  @Published var historyHasPrevious = true
  @Published var firstSequence: Int64 = 0
  @Published var lastSequence: Int64 = 0
  private var refreshNeeded = false
  private var refreshScheduled = false
  @Published var home: HomeReply?
  @Published var cliConnectionErrors: [String: String] = [:]
  @Published var control: ControlSnapshot?
  @Published var report: TaskUsageReport?
  private var reportRevision: Int64?
  @Published var selected: Int64?
  @Published var events: [EventRow] = []
  @Published private(set) var trunk: [TrunkItem] = []
  // Right pane: where the task works and what it changed. Changes reload only
  // when a chapter ends or the task opens, not on every poll.
  @Published private(set) var workspace: WorkspaceLocation?
  @Published private(set) var changes: WorkspaceChanges?
  private var changesKey: String?
  // The Lead's member ID from the task's pinned execution; nil until loaded.
  private var leadRole: String?
  @Published private var executionMembers: [String: (name: String, symbol: RoleSymbol)] = [:]
  // The open task's crew and Lead model, shown under the message box.
  @Published private(set) var taskCrew: TaskCrew?
  private var executionLoaded: Int64?
  // The task whose execution snapshot has answered, either way. The trunk waits
  // for it: without the Lead's role, Lead chapters would draw as branches first
  // and jump into place when the snapshot arrives.
  private var executionKnown: Int64?
  @Published var error: String?
  @Published var busy = false
  @Published var connected = false
  @Published var closing = false
  @Published var opened = false
  @Published var draft = ""
  @Published var historyNotice = ""
  @Published var detail = ""
  @Published var detailTitle = ""
  @Published var showDetail = false
  // Set for the full diff, shown as colored patches instead of raw text.
  @Published var detailChanges: WorkspaceChanges?
  @Published var project = ""
  @Published var newRequest = ""
  // The new task's crew; nil means the user's default crew.
  @Published var newChoice: CrewChoice?
  // The draft that "새 작업" set aside, restorable once while the new one is empty.
  @Published private(set) var previousDraft: NewTaskDraft?
  @Published var selectedTeam: Int64 = 0
  // Empty means the repository's default branch, resolved when the task is created.
  @Published var base = ""
  // The one background creation the host allows; kept across navigation.
  @Published private(set) var creation: TaskCreation?
  // One-line notes about how a task started, such as a failed fetch.
  @Published var startNotices: [Int64: String] = [:]
  @Published var projectInfo: ProjectInfoReply?
  // Follow-ups sent while work runs, oldest first, until the core delivers them.
  @Published private(set) var queued: [QueuedMessage] = []
  struct QueuedMessage: Equatable, Identifiable {
    let id: Int64
    let text: String
    // The core decides; a message about to be delivered can refuse changes.
    let editable: Bool
  }
  private let native: any NativeCalling
  init(native: any NativeCalling = NativeClient()) { self.native = native }
  private var cursor: TimelineCursor?
  private var timeline = TimelineModel()
  private var generation = 0
  private var visible = false
  private var polling = false
  private var reattachRequested = false
  private var drafts: [Int64: String] = [:]
  // Set once the user picks a folder or No folder; until then the first project is used.
  private var projectChosen = false
  private var creationDone: (request: String, done: @MainActor @Sendable () -> Void)?
  private var creationPolling = false
  private var messageReceipts: [Int64: (text: String, reply: Int64?, id: String)] = [:]

  // Project tasks and chats. A task still being created cannot be opened or trashed yet.
  var taskRows: [TaskRow] {
    let reserved = creation?.active == true ? creation?.progress?.task_id : nil
    return ((home?.tasks ?? []) + (home?.chats ?? [])).filter { $0.id != reserved }
  }
  // Chats run in a workspace Sitta manages; their project path is internal.
  func isChat(_ id: Int64?) -> Bool { home?.chats.contains { $0.id == id } ?? false }
  var teams: [TeamRow] { home?.teams ?? [] }
  var catalog: [JSON] { home?.catalog ?? [] }
  var canAct: Bool { connected && !busy && !closing }

  // Snapshots retain earlier accounts. Provider summaries show only accounts
  // in the connected catalog; task questions can still read their own account.
  var activeUsage: [ProviderUsage] {
    (home?.usage ?? []).filter { usage in
      catalog.contains {
        $0["model"]["provider"].text == usage.provider
          && $0["model"]["account"].text == usage.account
      }
    }
  }

  func usage(for identity: ModelIdentity) -> ProviderUsage? {
    guard let saved = home?.usage.first(where: {
      $0.provider == identity.provider && $0.account == identity.account
    }) else { return nil }
    return ProviderUsage(
      provider: saved.provider, account: saved.account, plan: saved.plan,
      windows: saved.windows.filter { $0.product == identity.product })
  }

  func open() {
    let root: URL
    if let value = ProcessInfo.processInfo.environment["SITTA_APP_DATA"] {
      root = URL(fileURLWithPath: value, isDirectory: true)
    } else {
      root = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        .appendingPathComponent("Sitta", isDirectory: true)
    }
    busy = true
    native.call(NativeRequests.Open(directory: root.path)) {
      [weak self] result in
      guard let self else { return }
      self.finishedRequest()
      switch result {
      case .success(let home):
        self.opened = true
        self.updateHome(home)
        self.startObserving()
      case .failure(let failure): self.failed(failure)
      }
    }
  }

  func shown() {
    visible = true
    if opened {
      refreshHome()
      if busy { reattachRequested = true } else if let selected { openTask(selected) }
      startObserving()
    }
  }
  func detached() {
    visible = false
    generation += 1
    connected = false
    if let selected { drafts[selected] = draft }
    native.setChangeHandler(nil)
    refreshNeeded = false
    native.call(NativeRequests.Detach()) { _ in }
  }
  private func finishedRequest() {
    busy = false
    if reattachRequested && visible && !closing {
      reattachRequested = false
      refreshHome()
      if let selected { openTask(selected) }
    }
    scheduleRefresh()
  }
  private func startObserving() {
    guard visible && opened && !closing else { return }
    native.setChangeHandler { [weak self] in self?.requestRefresh() }
    requestRefresh()
  }
  private func requestRefresh() {
    guard visible && opened && !closing else { return }
    pollCreation()
    refreshNeeded = true
    scheduleRefresh()
  }
  private func scheduleRefresh() {
    guard refreshNeeded && !refreshScheduled && visible && opened && !closing && !busy && !polling
    else { return }
    refreshScheduled = true
    // One scheduled refresh and one in-flight read, regardless of burst size.
    DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(100)) { [weak self] in
      guard let self else { return }
      self.refreshScheduled = false
      if self.refreshNeeded { self.poll() }
    }
  }
  private func updateHome(_ value: HomeReply) {
    home = value
    storage = value.storage
    if selectedTeam == 0 { selectedTeam = value.default_team.id }
    if !projectChosen, project.isEmpty, let first = value.projects.first { selectProject(first) }
  }
  /// Read the project's branches; a new project starts from its default branch.
  func selectProject(_ path: String) {
    projectChosen = true
    if project != path { base = "" }
    project = path
    projectInfo = nil
    guard opened && !closing && !path.isEmpty else { return }
    native.call(NativeRequests.ProjectInfo(project: path)) { [weak self] result in
      guard let self, self.project == path else { return }
      switch result {
      case .success(let info):
        self.projectInfo = info
        if !(info.git?.branches.contains { $0.reference == self.base } ?? false) { self.base = "" }
      case .failure(let failure): self.failed(failure)
      }
    }
  }
  // A new task without a folder starts as a chat.
  func selectNoFolder() { selectProject("") }
  func renameProject(_ path: String, to name: String?) {
    submit(NativeRequests.RenameProject(project: path, name: name)) { self.updateHome($0) }
  }
  func setProjectHidden(_ path: String, _ hidden: Bool) {
    submit(NativeRequests.SetProjectHidden(project: path, hidden: hidden)) { self.updateHome($0) }
  }
  func refreshHome(before: Int64? = nil) {
    guard opened && !closing else { return }
    native.call(NativeRequests.Home(before: before)) {
      [weak self] result in
      guard let self else { return }
      if case .success(let value) = result {
        self.updateHome(value)
      } else if case .failure(let e) = result {
        self.failed(e)
      }
    }
  }
  func openTask(_ id: Int64, prepare: Bool = false) {
    guard !busy && !closing else { return }
    if let selected { drafts[selected] = draft }
    browsingHistory = false
    historyHasPrevious = true
    firstSequence = 0
    lastSequence = 0
    selected = id
    draft = drafts[id] ?? ""
    generation += 1
    let epoch = generation
    connected = false
    busy = true
    control = nil
    report = nil
    reportRevision = nil
    cursor = nil
    events = []
    timeline = TimelineModel()
    trunk = []
    workspace = nil
    changes = nil
    changesKey = nil
    leadRole = nil
    executionMembers = [:]
    taskCrew = nil
    executionLoaded = nil
    executionKnown = nil
    historyNotice = ""
    let completion: @MainActor @Sendable (Result<TaskViewReply, NativeFailure>) -> Void = {
      [weak self] result in
      guard let self else { return }
      self.finishedRequest()
      guard self.generation == epoch && self.visible else { return }
      switch result {
      case .success(let value): self.applyView(value)
      case .failure(let failure): self.failed(failure)
      }
    }
    if prepare {
      native.call(NativeRequests.PrepareTask(task_id: id), completion: completion)
    } else {
      native.call(NativeRequests.OpenTask(task_id: id), completion: completion)
    }
  }
  private func applyState(_ value: ControlSnapshot, storage: StorageStatus) {
    if self.storage != storage { self.storage = storage }
    // The sidebar status comes from home, which is not polled; reread it when
    // the open task changes state, such as finishing.
    let stateChanged = control.map { Self.sidebarState($0) != Self.sidebarState(value) } ?? false
    if control != value { control = value }
    if stateChanged {
      refreshHome()
    }
    connected = true
  }
  private func applyReport(_ value: TaskUsageReport?, revision: Int64?) {
    if let value, report != value { report = value }
    reportRevision = revision
  }
  // The parts of a snapshot the sidebar status icon reflects. Status text
  // changes with task state, not with each turn.
  private struct SidebarState: Equatable {
    let running, cancelling, recovering, recovery, limit: Bool
    let pending: UInt64?
    let question, status: String?
    let waitingUntil: Int64?
  }
  private static func sidebarState(_ c: ControlSnapshot) -> SidebarState {
    SidebarState(
      running: c.running, cancelling: c.cancelling, recovering: c.recovering,
      recovery: c.recovery != nil, limit: c.limit_question != nil, pending: c.pending?.id,
      question: c.question, status: c.status, waitingUntil: c.waiting_until)
  }
  private func rebuildTrunk() {
    guard executionKnown == selected else {
      if !trunk.isEmpty { trunk = [] }
      if !queued.isEmpty { queued = [] }
      return
    }
    let waiting = timeline.rows.compactMap { row -> QueuedMessage? in
      guard row.kind == "task", let reference = row.reference, reference.kind == .message,
        let message = timeline.messages[reference.id], message.state == .pending, !message.deleted
      else { return nil }
      return QueuedMessage(id: reference.id, text: message.text ?? row.detail, editable: message.editable)
    }
    if waiting != queued { queued = waiting }
    let rows = timeline.rows
    var input = TrunkInput(
      task: timeline.task, rows: rows, chapters: timeline.chapters,
      checks: timeline.checks, messages: timeline.messages)
    input.chapterIndex = timeline.chapterIndex()
    input.leadRole = leadRole
    input.historyGap = timeline.historyGap || timeline.omitted
    input.running = control?.running ?? false
    input.question = control?.question
    let items = TrunkBuilder.items(input)
    if trunk != items { trunk = items }
  }
  private func loadChanges(session: String) {
    guard let selected else { return }
    let key = "\(selected)-\(timeline.changesRevision)"
    guard changesKey != key else { return }
    changesKey = key
    let epoch = generation
    native.call(NativeRequests.Diff(task_id: selected, session: session)) { [weak self] result in
      // A refused read (for example while a writer owns the folder) keeps the last list.
      guard let self, self.generation == epoch, case .success(let value) = result else { return }
      if self.changes != value { self.changes = value }
    }
  }
  private func loadExecution(_ id: Int64, session: String) {
    guard executionLoaded != id else { return }
    executionLoaded = id
    let epoch = generation
    native.call(NativeRequests.TaskExecution(task_id: id, session: session)) { [weak self] result in
      guard let self, self.generation == epoch else { return }
      self.executionKnown = id
      guard case .success(let snapshot) = result else {
        self.rebuildTrunk()
        return
      }
      self.leadRole = snapshot.config.orchestrator
      let lead = snapshot.config.roles.first { $0.id == snapshot.config.orchestrator }
      self.taskCrew = TaskCrew(
        name: snapshot.config.composition == .savedTeam ? snapshot.config.name : nil,
        lead: lead.flatMap { snapshot.config.model(for: $0) },
        members: snapshot.config.roles.map { role in
          TaskCrew.Member(
            symbol: role.symbol, name: role.name, model: snapshot.config.model(for: role),
            effort: snapshot.config.effort(for: role), lead: role.id == snapshot.config.orchestrator)
        })
      self.executionMembers = Dictionary(
        snapshot.config.roles.map { ($0.id, (name: $0.name, symbol: $0.symbol)) },
        uniquingKeysWith: { first, _ in first })
      self.rebuildTrunk()
    }
  }
  private func applyView(_ value: TaskViewReply) {
    applyState(value.control, storage: value.storage)
    applyReport(value.report, revision: value.report_revision)
    guard !browsingHistory else { rebuildTrunk(); return }
    let page = value.timeline
    cursor = page.cursor
    if firstSequence == 0 { firstSequence = page.entries.first?.seq ?? 0 }
    lastSequence = page.entries.last?.seq ?? lastSequence
    if page.omitted_through != nil || page.prior_history_unavailable {
      historyNotice = "Some progress from an earlier version was not saved."
    }
    if page.capture_unfinished { historyNotice = "The end of the last run may not have been saved." }
    timeline.apply(page)
    if events != timeline.rows { events = timeline.rows }
    rebuildTrunk()
    if let selected { loadExecution(selected, session: value.control.session) }
    if workspace != value.workspace { workspace = value.workspace }
    loadChanges(session: value.control.session)
    if timeline.omitted {
      firstSequence = timeline.rows.first?.lastSequence ?? firstSequence
      historyNotice = "Showing the latest 200 events. Earlier history loads on request."
    }
    if page.has_more { requestRefresh() }
  }
  private func failed(_ failure: NativeFailure) {
    if failure.invalidResponse { connected = false }
    error = failure.message
  }
  func poll() {
    pollCreation()
    guard visible && opened && !closing && !busy && !polling else { return }
    if let selected, let control {
      if browsingHistory {
        readUpdate(NativeRequests.State(task_id: selected, session: control.session, report_revision: reportRevision)) {
          $0.applyState($1.control, storage: $1.storage)
          $0.applyReport($1.report, revision: $1.report_revision)
          $0.rebuildTrunk()
        }
      } else {
        readUpdate(NativeRequests.Poll(task_id: selected, session: control.session, cursor: cursor, report_revision: reportRevision))
        {
          $0.applyView($1)
        }
      }
    } else {
      readUpdate(NativeRequests.Storage()) { $0.storage = $1 }
    }
  }
  private func readUpdate<Request: NativeRequest>(
    _ request: Request,
    apply: @escaping @MainActor @Sendable (AppModel, Request.Reply) -> Void
  ) {
    polling = true
    refreshNeeded = false
    let epoch = generation
    native.call(request) { [weak self] result in
      guard let self else { return }
      self.polling = false
      defer { self.scheduleRefresh() }
      guard self.generation == epoch && self.visible && !self.closing else { return }
      switch result {
      case .success(let value): apply(self, value)
      case .failure(let failure):
        self.connected = false
        self.failed(failure)
      }
    }
  }
  enum Action {
    case run, cancel, recover
    case respond(Bool)
    case answerLimit(LimitChoice)
  }
  // A task role's saved name and mark, from the attempts seen in this task.
  // The task's pinned crew names every role, including ones that have not run yet.
  func roleLabel(_ id: String) -> (name: String, symbol: RoleSymbol?) {
    if let member = executionMembers[id] { return (member.name, member.symbol) }
    let attempt = timeline.chapterIndex().roles[id]
    return (attempt?.roleName ?? id, attempt?.roleSymbol)
  }
  func action(_ name: Action) {
    guard canAct, let selected, let control else { return }
    let action: TaskAction
    switch name {
    case .run:
      action = .run(
        session: control.session, revision: control.revision, workflow: control.workflow_revision)
    case .cancel: action = .cancel(session: control.session, revision: control.revision)
    case .recover:
      guard let owner = control.recovery else { return }
      action = .recover(
        session: control.session, revision: control.revision, workflow: control.workflow_revision,
        owner: owner)
    case .respond(let accept):
      guard let prompt = control.pending else { return }
      action = .respond(
        session: control.session, revision: control.revision, request: prompt.id, accept: accept)
    case .answerLimit(let choice):
      guard control.limit_question != nil else { return }
      action = .answerLimit(
        session: control.session, revision: control.revision, workflow: control.workflow_revision,
        choice: choice)
    }
    submit(NativeRequests.Action(task_id: selected, action: action)) {
      self.control = $0.control
      self.poll()
      self.refreshHome()
    }
  }
  // expected_text makes the core refuse a change to text that moved on meanwhile.
  func editQueued(_ message: QueuedMessage, to text: String) {
    guard let selected, let control, message.editable, text != message.text,
      !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    else { return }
    submit(NativeRequests.Action(task_id: selected, action: .editPendingMessage(
      session: control.session, id: message.id, expectedText: message.text, text: text))
    ) {
      self.control = $0.control
      self.poll()
    }
  }
  func deleteQueued(_ message: QueuedMessage) {
    guard let selected, let control, message.editable else { return }
    submit(NativeRequests.Action(task_id: selected, action: .deletePendingMessage(
      session: control.session, id: message.id, expectedText: message.text))
    ) {
      self.control = $0.control
      self.poll()
    }
  }
  func sendMessage() {
    guard canAct, let selected, let control,
      !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    else { return }
    let text = draft
    let reply = control.question == nil && control.limit_question == nil ? nil : control.workflow_revision
    // A failed response may follow a committed answer. Keep its original
    // question and identity even after a refresh shows the next workflow state.
    if messageReceipts[selected]?.text != text {
      messageReceipts[selected] = (text, reply, UUID().uuidString)
    }
    guard let receipt = messageReceipts[selected] else { return }
    busy = true
    let epoch = generation
    native.call(
      NativeRequests.Action(
        task_id: selected,
        action: .message(session: control.session, id: receipt.id, text: text, reply: receipt.reply))
    ) { [weak self] result in
      guard let self else { return }
      self.finishedRequest()
      switch result {
      case .success(let value):
        self.messageReceipts.removeValue(forKey: selected)
        if self.drafts[selected] == text { self.drafts[selected] = "" }
        if self.selected == selected && self.draft == text { self.draft = "" }
        if self.generation == epoch && self.visible {
          self.control = value.control
          self.poll()
          self.refreshHome()
        }
      case .failure(let failure):
        if failure.staleQuestion { self.messageReceipts.removeValue(forKey: selected) }
        self.failed(failure)
        if failure.staleQuestion { self.poll() }
      }
    }
  }
  private func submit<Request: NativeRequest>(
    _ request: Request, success: @escaping @MainActor @Sendable (Request.Reply) -> Void
  ) {
    guard !busy && !closing else { return }
    busy = true
    error = nil
    let epoch = generation
    native.call(request) { [weak self] result in
      guard let self else { return }
      self.finishedRequest()
      guard self.generation == epoch && self.visible && !self.closing else { return }
      switch result {
      case .success(let data): success(data)
      case .failure(let failure): self.failed(failure)
      }
    }
  }
  func verifyCLIConnection(_ provider: String) {
    guard !busy && !closing else { return }
    busy = true
    error = nil
    native.call(NativeRequests.VerifyCLIConnection(provider: provider)) { [weak self] result in
      guard let self else { return }
      self.finishedRequest()
      switch result {
      case .success(let value):
        self.cliConnectionErrors.removeValue(forKey: provider)
        self.updateHome(value)
        self.connected = false
        if let selected = self.selected, self.visible { self.openTask(selected) }
      case .failure(let failure):
        self.cliConnectionErrors[provider] = failure.message
        self.failed(failure)
      }
    }
  }
  /// Save per-window ceilings keyed by policy provider (openai, anthropic,
  /// google). One request runs at a time, so providers are saved in sequence.
  func setLimits(_ changes: [(provider: String, account: String?, limits: [String: Double])]) {
    guard let first = changes.first else { return }
    let client =
      ["openai": "codex", "anthropic": "claude", "google": "gemini"][first.provider] ?? first.provider
    submit(NativeRequests.SetLimits(provider: client, account: first.account, limits: first.limits)) {
      self.updateHome($0)
      self.setLimits(Array(changes.dropFirst()))
    }
  }
  // Progress arrives in Home on change notifications; the first cap applies
  // only to a new account and can be changed under usage limits afterwards.
  func beginConnection(_ provider: String, account: String? = nil) {
    submit(NativeRequests.BeginConnection(provider: provider, account: account, max_percent: 90)) {
      self.updateHome($0)
    }
  }
  // Registers another account under its own CLI profile; retrying passes that profile.
  func beginAccountLogin(_ provider: String, label: String, profile: String? = nil) {
    submit(NativeRequests.BeginAccountLogin(provider: provider, label: label, profile: profile)) {
      self.updateHome($0)
    }
  }
  // A connected login is named by its account, a registration awaiting login by its profile.
  func renameAccount(_ client: ClientConfiguration, to label: String) {
    submit(NativeRequests.RenameAccount(
      provider: client.provider, account: client.account,
      profile: client.account == nil ? client.profile : nil, label: label)
    ) { self.updateHome($0) }
  }
  // Without confirmed uses this only previews what removal would clear. The
  // confirmation echoes that preview; a changed setting is refused and previewed again.
  func removeAccount(
    _ client: ClientConfiguration, confirmed: [AccountUse]? = nil,
    preview: @escaping @MainActor @Sendable ([AccountUse]) -> Void = { _ in }
  ) {
    submit(NativeRequests.RemoveAccount(
      provider: client.provider, account: client.account,
      profile: client.account == nil ? client.profile : nil, confirmed_uses: confirmed)
    ) { reply in
      self.updateHome(reply.home)
      if reply.removed { self.loadCrews() } else { preview(reply.uses) }
    }
  }
  func cancelConnection() {
    submit(NativeRequests.CancelConnection()) { self.updateHome($0) }
  }
  func setProviderCredits(_ provider: String, _ allowed: Bool) {
    submit(NativeRequests.SetProviderCredits(provider: provider, allowed: allowed)) { self.updateHome($0) }
  }
  // A saved crew, the Lead alone, or the Lead with chosen roles; nil uses the
  // selected saved team. The host prepares the workspace in the background.
  func createTask(
    crew: CrewSelection? = nil, done: @escaping @MainActor @Sendable () -> Void
  ) {
    guard creation?.active != true else { return }
    let request = newRequest
    guard
      let crew = crew
        ?? teams.first(where: { $0.reference.id == selectedTeam }).map({ .team($0.reference) })
    else { return }
    submit(NativeRequests.CreateCrewTask(
        project: project.isEmpty ? nil : project, base: project.isEmpty ? "" : base, crew: crew,
        request: request)) {
      self.creation = nil
      self.creationDone = (request, done)
      self.applyCreation($0)
    }
  }
  // "새 작업" from anywhere, by button or ⌘N, starts a fresh draft: no request,
  // the default crew and the default branch. A draft with content is kept so one
  // undo brings it back; roles, crews and existing tasks are untouched.
  func startNewDraft() {
    let current = NewTaskDraft(request: newRequest, choice: newChoice, base: base)
    if !current.isEmpty { previousDraft = current }
    newRequest = ""
    newChoice = nil
    base = ""
  }
  func restoreDraft() {
    guard let draft = previousDraft else { return }
    newRequest = draft.request
    newChoice = draft.choice
    base = draft.base
    previousDraft = nil
  }
  func cancelCreation() { stopCreation(fallback: false) }
  func continueWithoutWorktree() { stopCreation(fallback: true) }
  // A failed creation stays on screen until the user closes it.
  func dismissCreation() {
    if creation?.active == false { creation = nil }
  }
  private func stopCreation(fallback: Bool) {
    guard let creation, creation.active, creation.state != "stopping" else { return }
    let id = creation.operation_id
    if fallback {
      submit(NativeRequests.ContinueWithoutWorktree(operation_id: id)) { self.applyCreation($0) }
    } else {
      submit(NativeRequests.CancelTaskCreation(operation_id: id)) { self.applyCreation($0) }
    }
  }
  private func pollCreation() {
    guard let creation, creation.active, !creationPolling, opened, !closing else { return }
    creationPolling = true
    native.call(NativeRequests.PollTaskCreation(operation_id: creation.operation_id)) {
      [weak self] result in
      guard let self else { return }
      self.creationPolling = false
      switch result {
      case .success(let value): self.applyCreation(value)
      case .failure(let failure): self.failed(failure)
      }
    }
  }
  private func applyCreation(_ value: TaskCreation) {
    guard creation == nil || creation?.operation_id == value.operation_id else { return }
    switch value.state {
    case "ready":
      creation = nil
      guard let result = value.result, let pending = creationDone else { return }
      creationDone = nil
      if let start = result.git_start, start.source == "local_fallback" {
        startNotices[result.task_id] =
          "Couldn't fetch \(start.base_branch) from the remote, so this started from the local \(start.base_branch)."
      }
      adoptCreated(result, request: pending.request, done: pending.done)
    case "cancelled":
      creation = nil
      creationDone = nil
    default:
      creation = value
      // Change notifications drive polling; this only covers a missed one.
      if value.active {
        DispatchQueue.main.asyncAfter(deadline: .now() + .seconds(1)) { [weak self] in
          self?.pollCreation()
        }
      }
    }
  }
  private func adoptCreated(
    _ value: CreatedTaskReply, request: String, done: @escaping @MainActor @Sendable () -> Void
  ) {
    if let selected { drafts[selected] = draft }
    generation += 1
    browsingHistory = false
    historyHasPrevious = true
    firstSequence = 0
    lastSequence = 0
    selected = value.task_id
    draft = ""
    events = []
    timeline = TimelineModel()
    workspace = nil
    changes = nil
    changesKey = nil
    leadRole = nil
    executionMembers = [:]
    taskCrew = nil
    executionLoaded = nil
    executionKnown = nil
    cursor = nil
    historyNotice = ""
    applyView(value.view)
    updateHome(value.home)
    if let failure = value.run_error {
      error = "Saved the task but couldn't run it: " + failure
    }
    if newRequest == request {
      newRequest = ""
      newChoice = nil
      previousDraft = nil
      done()
    }
  }
  // Crew screen edits. Each saved change rereads crews, roles and home rows.
  private func crewEdited() {
    loadCrews()
    refreshHome()
  }
  func createRole(
    _ definition: RoleDefinition, into teams: [ExecutionSnapshot],
    done: @escaping @MainActor @Sendable (RoleRevision) -> Void
  ) {
    submit(NativeRequests.CreateRole(definition: definition)) { role in
      self.addRole(role.reference, to: teams)
      done(role)
    }
  }
  private func addRole(_ role: RoleReference, to teams: [ExecutionSnapshot]) {
    guard let team = teams.first else { return crewEdited() }
    let bindings = team.config.roles.compactMap(RoleBinding.init) + [RoleBinding(role: role)]
    submit(NativeRequests.UpdateRoleTeam(expected: team.reference, bindings: bindings)) { _ in
      self.addRole(role, to: Array(teams.dropFirst()))
    }
  }
  func updateRole(_ role: RoleRevision, _ definition: RoleDefinition) {
    submit(NativeRequests.UpdateRole(expected: role.reference, definition: definition)) { _ in
      self.crewEdited()
    }
  }
  func deleteRole(_ role: RoleRevision) {
    submit(NativeRequests.DeleteRole(expected: role.reference)) { value in
      self.crews = value
      self.refreshHome()
    }
  }
  func setCrewMembers(_ team: ExecutionSnapshot, _ bindings: [RoleBinding]) {
    submit(NativeRequests.UpdateRoleTeam(expected: team.reference, bindings: bindings)) { _ in
      self.crewEdited()
    }
  }
  func createCrew(name: String, bindings: [RoleBinding]) {
    submit(NativeRequests.CreateRoleTeam(name: name, bindings: bindings)) { _ in self.crewEdited() }
  }
  func copyCrew(_ team: ExecutionSnapshot, name: String) {
    submit(NativeRequests.CopyTeam(source: team.reference, name: name)) {
      self.updateHome($0)
      self.loadCrews()
    }
  }
  // The host keeps one default: with several crews left, deleting the default
  // needs the user's replacement; with one left, the host picks it.
  func deleteCrew(_ team: ExecutionSnapshot, replacement: Int64?) {
    submit(NativeRequests.DeleteTeam(expected: team.reference, replacement_default: replacement)) {
      value in
      self.crews = value
      if self.selectedTeam == team.reference.id { self.selectedTeam = value.default_team.id }
      self.refreshHome()
    }
  }
  func makeDefaultCrew(_ team: ExecutionSnapshot) {
    submit(NativeRequests.DefaultTeam(id: team.reference.id)) {
      self.selectedTeam = team.reference.id
      self.updateHome($0)
      self.loadCrews()
    }
  }
  // Nil values restore the role's own setting for that field.
  func setCrewExecution(
    _ team: ExecutionSnapshot, role: Int64, model: ModelIdentity?, effort: Effort?, speed: Speed?
  ) {
    submit(
      NativeRequests.SetRoleExecution(
        expected: team.reference, role: role, model: model, effort: effort, speed: speed)
    ) { _ in self.crewEdited() }
  }

  // Saved crews and roles for the new-task picker; read when the picker opens.
  @Published private(set) var crews: CrewsReply?
  func loadCrews() {
    guard opened && !closing else { return }
    native.call(NativeRequests.Crews()) { [weak self] result in
      guard let self, case .success(let value) = result else { return }
      self.crews = value
    }
  }
  func inspect(_ reference: TimelineReference) {
    guard canAct, let selected, let control else { return }
    submit(
      NativeRequests.Reference(task_id: selected, session: control.session, reference: reference)
    ) {
      self.detailTitle = "Saved run evidence"
      self.detail = $0
      self.detailChanges = nil
      self.showDetail = true
    }
  }
  func diff() {
    guard canAct, let selected, let control else { return }
    submit(NativeRequests.Diff(task_id: selected, session: control.session)) {
      self.detailTitle = "Task changes"
      self.detail = ""
      self.detailChanges = $0
      self.showDetail = true
    }
  }
  var storageLabel: String {
    guard let bytes = storage?.bytes else { return "Checking storage…" }
    return "Storage "
      + ByteCountFormatter.string(fromByteCount: Int64(clamping: bytes), countStyle: .file)
  }
  var storageHelp: String {
    let date = Date(timeIntervalSince1970: Double(storage?.measured_ms ?? 0) / 1000)
    let measured =
      storage?.measured_ms == nil ? "Not measured yet." : "Last measured: " + date.formatted()
    return "Sitta data, including Trash. Checked every 5 minutes.\n" + measured
      + (storage?.error.map { "\n" + $0 } ?? "")
  }
  func refreshTrash(before: Int64? = nil) {
    guard opened && !closing else { return }
    native.call(NativeRequests.Trash(before: before)) {
      [weak self] result in
      switch result {
      case .success(let value): self?.trash = value
      case .failure(let failure): self?.failed(failure)
      }
    }
  }
  func trashTask(_ id: Int64) {
    guard !busy && !closing else { return }
    busy = true
    error = nil
    if selected == id {
      generation += 1
      connected = false
    }
    native.call(NativeRequests.TrashTask(task_id: id)) {
      [weak self] result in
      guard let self else { return }
      switch result {
      case .success(let value):
        if self.selected == id {
          self.generation += 1
          self.selected = nil
          self.control = nil
          self.report = nil
          self.reportRevision = nil
          self.connected = false
          self.events = []
          self.draft = ""
        }
        self.drafts.removeValue(forKey: id)
        self.messageReceipts.removeValue(forKey: id)
        self.updateHome(value)
        self.refreshTrash()
      case .failure(let failure): self.failed(failure)
      }
      self.finishedRequest()
    }
  }
  func restoreTask(_ id: Int64) {
    submit(NativeRequests.RestoreTask(task_id: id)) {
      self.updateHome($0)
      self.refreshTrash()
    }
  }
  func history(before: Int64) {
    guard canAct, let selected, let control else { return }
    submit(NativeRequests.History(task_id: selected, session: control.session, before: before)) {
      page in
      guard !page.entries.isEmpty else {
        self.historyHasPrevious = false
        self.historyNotice = "No earlier history."
        return
      }
      self.browsingHistory = true
      self.timeline = TimelineModel()
      self.timeline.apply(page, combineStreams: false)
      self.historyHasMore = page.has_more
      self.events = self.timeline.rows
      self.rebuildTrunk()
      self.firstSequence = page.entries.first?.seq ?? 0
      self.lastSequence = page.entries.last?.seq ?? 0
      self.historyHasPrevious = self.firstSequence > max(1, (page.omitted_through ?? 0) + 1)
      self.historyNotice =
        page.omitted_through != nil ? "Some history from an earlier version was not saved." : "Viewing earlier history."
    }
  }
  func pickFolder() {
    let panel = NSOpenPanel()
    panel.canChooseDirectories = true
    panel.canChooseFiles = false
    panel.canCreateDirectories = false
    panel.prompt = "Choose a project"
    if panel.runModal() == .OK, let path = panel.url?.path { selectProject(path) }
  }
  func shutdown(completion: @escaping @MainActor @Sendable (Bool) -> Void) {
    closing = true
    connected = false
    generation += 1
    native.setChangeHandler(nil)
    refreshNeeded = false
    native.call(NativeRequests.Shutdown()) { [weak self] result in
      switch result {
      case .success: completion(true)
      case .failure(let failure):
        self?.error = failure.message
        completion(false)
      }
    }
  }
}

// What the crew picker chose: a saved crew, or the Lead with any extra roles.
enum CrewChoice: Equatable {
  case team(ExecutionReference)
  case roles(Set<Int64>)
}

// A new-task draft: the request, the crew choice and the starting branch.
struct NewTaskDraft: Equatable {
  let request: String
  let choice: CrewChoice?
  let base: String
  var isEmpty: Bool {
    request.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && choice == nil && base.isEmpty
  }
}

// A saved crew has a name; an ad hoc pick does not.
// CLI rows use the adapter IDs; usage, plans and limits use model provider IDs.
enum ProviderID {
  static func usage(_ cli: String) -> String {
    switch cli {
    case "codex": "openai"
    case "claude": "anthropic"
    case "gemini": "google"
    default: cli
    }
  }
}

extension AppModel {
  // The name saved with the open task for the account it ran on, shown once the
  // provider has several. Names survive renames and removal; Home's are never used.
  func taskAccountLabel(_ identity: ModelIdentity, attempt: Int64? = nil) -> String? {
    guard let report else { return nil }
    let match = report.attempts.last { item in
      attempt.map { item.attempt.id == $0 } ?? (item.attempt.assignment.model == identity)
    }
    let label = match?.attempt.account_label
      ?? report.account_labels?.first {
        $0.provider == identity.provider && $0.account == identity.account && $0.product == identity.product
      }?.label
    guard let label else { return nil }
    let seen = Set(report.attempts.map(\.attempt.assignment.model).filter { $0.provider == identity.provider }.map(\.account))
      .union((report.account_labels ?? []).filter { $0.provider == identity.provider }.map(\.account))
    return seen.count > 1 || (home?.clients ?? []).filter { ProviderID.usage($0.provider) == identity.provider && $0.account != nil }.count > 1 ? label : nil
  }
  func taskAccountLabel(attempt: Int64) -> String? {
    guard let identity = report?.attempts.first(where: { $0.attempt.id == attempt })?.attempt.assignment.model
    else { return nil }
    return taskAccountLabel(identity, attempt: attempt)
  }
}

struct TaskCrew: Equatable {
  struct Member: Equatable {
    let symbol: RoleSymbol
    let name: String
    let model: ModelIdentity?
    let effort: Effort?
    let lead: Bool
  }
  let name: String?
  let lead: ModelIdentity?
  var members: [Member] = []
}
