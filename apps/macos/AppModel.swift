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
  @Published var cliUpdates: CLIUpdateSnapshot?
  private var cliRefreshScheduled = false
  private var cliApplying: Set<String> = []
  private var cliConnections: [String: Double] = [:]
  @Published var cliConnectionErrors: [String: String] = [:]
  @Published var cliLoginOpened: Set<String> = []
  @Published var roleRecommendation: RoleRecommendationPreview?
  @Published var roleRecommendationTask: Int64?
  @Published private(set) var recommendationReadyTask: Int64?
  @Published var control: ControlSnapshot?
  @Published var report: TaskUsageReport?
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
  private let native: any NativeCalling
  init(native: any NativeCalling = NativeClient()) { self.native = native }
  private var cursor: TimelineCursor?
  private var timeline = TimelineModel()
  private var generation = 0
  private var visible = false
  private var polling = false
  private var reattachRequested = false
  private var drafts: [Int64: String] = [:]
  private var creationDone: (request: String, done: @MainActor @Sendable () -> Void)?
  private var creationPolling = false
  private var messageReceipts: [Int64: (text: String, reply: Int64?, id: String)] = [:]

  // A task still being created cannot be opened or trashed yet.
  var taskRows: [TaskRow] {
    let reserved = creation?.active == true ? creation?.progress?.task_id : nil
    return (home?.tasks ?? []).filter { $0.id != reserved }
  }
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
    if cliUpdates?.busy != nil || cliUpdates?.rows.contains(where: { $0.prepared?.auto_apply == true }) == true {
      scheduleCLIRefresh()
    }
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
    if let cli = value.cli_updates { applyCLIStatus(cli) }
    storage = value.storage
    if selectedTeam == 0 { selectedTeam = value.default_team.id }
    if project.isEmpty, let first = value.projects.first { selectProject(first) }
  }
  /// Read the project's branches; a new project starts from its default branch.
  func selectProject(_ path: String) {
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
    rebuildTrunk()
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
      return
    }
    var rows = timeline.rows
    if timeline.task?.request.hasPrefix("역할별 모델 추천\n") == true {
      struct Draft: Decodable { let roles: [RoleRecommendationPreview.Choice] }
      for index in rows.indices where rows[index].kind == "answer" {
        if let data = rows[index].text.data(using: .utf8),
          let draft = try? JSONDecoder().decode(Draft.self, from: data), !draft.roles.isEmpty {
          rows[index].text = "역할별 모델 추천안을 작성했습니다. ‘역할 추천 확인’에서 추천 이유를 읽고 원하는 항목을 적용하세요."
        }
      }
    }
    var input = TrunkInput(
      task: timeline.task, rows: rows, chapters: timeline.chapters,
      checks: timeline.checks, messages: timeline.messages)
    input.leadRole = leadRole
    input.historyGap = timeline.historyGap || timeline.omitted
    input.running = control?.running ?? false
    input.question = control?.question
    let items = TrunkBuilder.items(input)
    if trunk != items { trunk = items }
  }
  private func loadChanges(session: String) {
    guard let selected else { return }
    let ended = timeline.chapters.values.filter { $0.ended_ms != nil }.count
    let key = "\(selected)-\(ended)-\(timeline.checks.count)"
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
    if report != value.report { report = value.report }
    guard !browsingHistory else { return }
    let page = value.timeline
    cursor = page.cursor
    if firstSequence == 0 { firstSequence = page.entries.first?.seq ?? 0 }
    lastSequence = page.entries.last?.seq ?? lastSequence
    if page.omitted_through != nil || page.prior_history_unavailable {
      historyNotice = "이전 버전에서 저장하지 않은 진행 기록이 있습니다."
    }
    if page.capture_unfinished { historyNotice = "이전 실행의 마지막 진행 기록이 일부 저장되지 않았을 수 있습니다." }
    timeline.apply(page)
    recommendationReadyTask = page.task.state == "Completed"
      && page.task.request.hasPrefix("역할별 모델 추천\n") ? page.task.id : nil
    if events != timeline.rows { events = timeline.rows }
    rebuildTrunk()
    if let selected { loadExecution(selected, session: value.control.session) }
    if workspace != value.workspace { workspace = value.workspace }
    loadChanges(session: value.control.session)
    if timeline.omitted {
      firstSequence = timeline.rows.first?.lastSequence ?? firstSequence
      historyNotice = "화면에는 최근 기록을 최대 200개 표시합니다. 이전 기록 버튼으로 저장된 기록을 읽을 수 있습니다."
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
        readUpdate(NativeRequests.State(task_id: selected, session: control.session)) {
          $0.applyState($1.control, storage: $1.storage)
          if $0.report != $1.report { $0.report = $1.report }
        }
      } else {
        readUpdate(NativeRequests.Poll(task_id: selected, session: control.session, cursor: cursor))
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
    let attempt = timeline.chapters.values.first { $0.source.role == id && $0.role_name != nil }
    return (attempt?.role_name ?? id, attempt?.role_symbol)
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
  private func scheduleCLIRefresh() {
    guard !cliRefreshScheduled && !closing else { return }
    cliRefreshScheduled = true
    // Coalesce ordinary task events while an update is in progress. The worker
    // emits its completion through the existing observation channel.
    DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(300)) { [weak self] in
      guard let self else { return }
      self.cliRefreshScheduled = false
      guard self.visible && !self.closing else { return }
      self.native.call(NativeRequests.CLIUpdates()) { [weak self] result in
        guard let self else { return }
        if case .success(let value) = result { self.applyCLIStatus(value) }
      }
    }
  }
  private func applyCLIStatus(_ value: CLIUpdateSnapshot) {
    cliUpdates = value
    guard !value.active_work && !closing else { return }
    if let row = value.rows.first(where: {
      $0.prepared?.source == nil && $0.prepared != nil && self.cliConnections[$0.provider] != nil
    }) {
      DispatchQueue.main.async { [weak self] in
        guard let self, let percent = self.cliConnections[row.provider],
          let current = self.cliUpdates?.rows.first(where: { $0.provider == row.provider }),
          let prepared = current.prepared, prepared.source == nil,
          self.cliUpdates?.active_work == false, !self.closing else { return }
        if self.busy { self.scheduleCLIRefresh(); return }
        self.cliConnections.removeValue(forKey: row.provider)
        self.saveCLIConnection(provider: current.provider, executable: prepared.executable, percent: percent)
      }
      return
    }
    guard let row = value.rows.first(where: {
      $0.prepared?.auto_apply == true && $0.prepared?.source != nil && !cliApplying.contains($0.provider)
    }) else { return }
    // Avoid entering the native host from within another response handler.
    DispatchQueue.main.async { [weak self] in
      guard let self, !self.cliApplying.contains(row.provider),
        self.cliUpdates?.rows.first(where: { $0.provider == row.provider })?.prepared?.auto_apply == true
      else { return }
      if self.busy { self.scheduleCLIRefresh(); return }
      self.applyCLIUpdate(row.provider)
    }
  }
  func connectCLI(_ row: CLIRelease, percent: Double) {
    guard !busy && !closing else { return }
    cliConnectionErrors.removeValue(forKey: row.provider)
    if let prepared = row.prepared {
      if prepared.source != nil { applyCLIUpdate(row.provider); return }
      cliConnections[row.provider] = percent
      if let state = cliUpdates { applyCLIStatus(state) }
    } else {
      if row.executable == nil { cliConnections[row.provider] = percent }
      installCLIUpdate(row)
    }
  }
  func configureCLIConnection(_ row: CLIRelease, percent: Double) {
    guard let current = cliUpdates?.rows.first(where: { $0.provider == row.provider }),
      current.prepared == nil, let executable = current.executable else { return }
    saveCLIConnection(provider: row.provider, executable: executable, percent: percent)
  }
  private func saveCLIConnection(provider: String, executable: String, percent: Double) {
    guard !busy && !closing else { return }
    busy = true
    error = nil
    native.call(NativeRequests.Connect(
      client: .init(provider: provider, executable: executable),
      workspace: nil, max_percent: percent
    )) { [weak self] result in
      guard let self else { return }
      self.finishedRequest()
      switch result {
      case .success(let value):
        self.cliConnectionErrors.removeValue(forKey: provider)
        self.cliLoginOpened.remove(provider)
        self.updateHome(value.home)
        self.connected = false
        if let selected = self.selected, self.visible { self.openTask(selected) }
      case .failure(let failure):
        self.cliConnectionErrors[provider] = failure.message
        self.failed(failure)
      }
    }
  }
  func openCLILogin(_ provider: String) {
    submit(NativeRequests.PrepareCLILogin(provider: provider)) { launcher in
      guard let terminal = NSWorkspace.shared.urlForApplication(withBundleIdentifier: "com.apple.Terminal") else {
        self.error = "로그인을 열 수 없습니다. Terminal 앱을 확인하세요."
        return
      }
      let configuration = NSWorkspace.OpenConfiguration()
      NSWorkspace.shared.open([URL(fileURLWithPath: launcher.path)],
        withApplicationAt: terminal, configuration: configuration) { [weak self] _, failure in
        Task { @MainActor in
          guard let self else { return }
          if let failure { self.error = "로그인을 열지 못했습니다: \(failure.localizedDescription)" }
          else { self.cliLoginOpened.insert(provider) }
        }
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
        self.cliLoginOpened.remove(provider)
        self.updateHome(value)
        self.connected = false
        if let selected = self.selected, self.visible { self.openTask(selected) }
      case .failure(let failure):
        self.cliConnectionErrors[provider] = failure.message
        self.failed(failure)
      }
    }
  }
  func checkCLIUpdates(force: Bool = true) {
    guard opened && !closing else { return }
    native.call(NativeRequests.CheckCLIUpdates(force: force)) { [weak self] result in
      guard let self else { return }
      switch result {
      case .success(let value): self.applyCLIStatus(value)
      case .failure(let failure): self.failed(failure)
      }
    }
  }
  func installCLIUpdate(_ row: CLIRelease) {
    submit(NativeRequests.InstallCLIUpdate(provider: row.provider, version: row.recommended)) {
      self.cliApplying.remove(row.provider)
      self.applyCLIStatus($0)
    }
  }
  func applyCLIUpdate(_ provider: String) {
    guard !busy && !closing else { return }
    cliApplying.insert(provider)
    submit(NativeRequests.ApplyCLIUpdate(provider: provider)) { value in
      if value.cli_updates?.rows.first(where: { $0.provider == provider })?.prepared != nil {
        self.cliApplying.remove(provider)
        self.updateHome(value)
      } else {
        self.updateHome(value)
        self.connected = false
        if let selected = self.selected { self.openTask(selected) }
      }
    }
    scheduleCLIRefresh()
  }
  func rollbackCLIUpdate(_ provider: String) {
    submit(NativeRequests.RollbackCLIUpdate(provider: provider)) {
      self.updateHome($0)
      self.connected = false
      if let selected = self.selected { self.openTask(selected) }
    }
  }
  func discardCLIUpdate(_ provider: String) {
    cliConnections.removeValue(forKey: provider)
    cliConnectionErrors.removeValue(forKey: provider)
    cliLoginOpened.remove(provider)
    submit(NativeRequests.DiscardCLIUpdate(provider: provider)) { self.applyCLIStatus($0) }
  }
  func cancelCLIUpdate() {
    cliConnections.removeAll()
    submit(NativeRequests.CancelCLIUpdate()) { self.applyCLIStatus($0) }
  }
  /// Save per-window ceilings keyed by policy provider (openai, anthropic,
  /// google). One request runs at a time, so providers are saved in sequence.
  func setLimits(_ changes: [(provider: String, limits: [String: Double])]) {
    guard let first = changes.first else { return }
    let client =
      ["openai": "codex", "anthropic": "claude", "google": "gemini"][first.provider] ?? first.provider
    submit(NativeRequests.SetLimits(provider: client, limits: first.limits)) {
      self.updateHome($0)
      self.setLimits(Array(changes.dropFirst()))
    }
  }
  func recommendRoles(identity: JSON, effort: JSON, done: @escaping @MainActor @Sendable () -> Void) {
    do {
      let identity = try JSONDecoder().decode(ModelIdentity.self, from: JSONEncoder().encode(identity))
      let effort = try JSONDecoder().decode(Effort.self, from: JSONEncoder().encode(effort))
      submit(NativeRequests.RecommendRoles(model: identity, effort: effort)) { value in
        self.roleRecommendation = nil
        self.roleRecommendationTask = nil
        self.adoptCreated(value, request: "", done: {})
        done()
      }
    } catch { self.error = error.localizedDescription }
  }
  func previewRoleRecommendations(_ task: Int64) {
    roleRecommendation = nil
    roleRecommendationTask = nil
    submit(NativeRequests.RoleRecommendations(task_id: task)) { value in
      self.roleRecommendationTask = task
      self.roleRecommendation = value
      self.loadCrews()
    }
  }
  func applyRoleRecommendation(_ choice: RoleRecommendationPreview.Choice) {
    guard let task = roleRecommendationTask, let preview = roleRecommendation else { return }
    submit(NativeRequests.ApplyRoleRecommendation(task_id: task, revision: preview.revision, role: choice.role)) { _ in
      self.loadCrews()
      self.refreshHome()
    }
  }
  func setClaudeCredits(_ allowed: Bool) {
    submit(NativeRequests.SetClaudeCredits(allowed: allowed)) { self.updateHome($0) }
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
    submit(NativeRequests.CreateCrewTask(project: project, base: base, crew: crew, request: request)) {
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
          "원격의 \(start.base_branch)를 받지 못해 이 컴퓨터에 있는 \(start.base_branch)에서 시작했어요."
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
      error = "작업을 저장했지만 실행하지 못했습니다: " + failure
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
      self.detailTitle = "저장된 실행 근거"
      self.detail = $0
      self.detailChanges = nil
      self.showDetail = true
    }
  }
  func diff() {
    guard canAct, let selected, let control else { return }
    submit(NativeRequests.Diff(task_id: selected, session: control.session)) {
      self.detailTitle = "작업 변경"
      self.detail = ""
      self.detailChanges = $0
      self.showDetail = true
    }
  }
  var storageLabel: String {
    guard let bytes = storage?.bytes else { return "저장 공간 확인 중…" }
    return "저장 공간 "
      + ByteCountFormatter.string(fromByteCount: Int64(clamping: bytes), countStyle: .file)
  }
  var storageHelp: String {
    let date = Date(timeIntervalSince1970: Double(storage?.measured_ms ?? 0) / 1000)
    let measured =
      storage?.measured_ms == nil ? "아직 측정하지 않았습니다." : "마지막 측정: " + date.formatted()
    return "휴지통을 포함한 Sitta 데이터입니다. 5분마다 확인합니다.\n" + measured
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
        self.historyNotice = "더 이전에 저장된 기록이 없습니다."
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
        page.omitted_through != nil ? "이전 버전에서 저장하지 않은 기록이 있습니다." : "저장된 이전 기록을 보고 있습니다."
    }
  }
  func pickFolder() {
    let panel = NSOpenPanel()
    panel.canChooseDirectories = true
    panel.canChooseFiles = false
    panel.canCreateDirectories = false
    panel.prompt = "프로젝트 선택"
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
