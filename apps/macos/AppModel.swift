import AppKit
import Observation
import SwiftUI

@Observable
final class AppModel {
  var trash: TrashReply?
  var storage: StorageStatus?
  private(set) var historyLoading = false
  @ObservationIgnored private var taskRefresh = RefreshRead()
  @ObservationIgnored private var homeRefresh = RefreshRead()
  @ObservationIgnored private var storageRefresh = RefreshRead()
  @ObservationIgnored private var changesRefresh = RefreshRead()
  @ObservationIgnored private var filesRefresh = RefreshRead()
  @ObservationIgnored private var executionRefresh = RefreshRead()
  @ObservationIgnored private var refreshTimer: Task<Void, Never>?
  @ObservationIgnored private var cliCheckTimer: Task<Void, Never>?
  @ObservationIgnored private var refreshDeadline: ContinuousClock.Instant?
  @ObservationIgnored private var observing = false
  @ObservationIgnored private var needsReattach = false
  @ObservationIgnored private var homeBefore: Int64?
  // Older Home pages the user asked for, kept across refreshes of the first page.
  struct OlderTasks {
    var rows: [TaskRow] = []
    var chats: Set<Int64> = []
    var cursor: Int64?
    var pages = 0
    var more = false
    var loading = false
  }
  private(set) var older = OlderTasks()
  // Sidebar search reads every task in the store, not only the loaded pages.
  struct TaskSearch {
    var query: String
    var rows: [TaskRow] = []
    var chats: Set<Int64> = []
    var cursor: Int64?
    var more = false
    var loading = true
    // False until the first reply; the loaded tasks stay on screen until then.
    var answered = false
  }
  private(set) var search: TaskSearch?
  var home: HomeReply?
  var cliConnectionErrors: [String: String] = [:]
  var cliRecoveries: [String: CLIRecovery] = [:]
  var control: ControlSnapshot? {
    didSet {
      guard let control, let selected, let draft = elicitationDrafts[selected] else { return }
      if !(["mcp_elicitation", "codex_user_input"].contains(control.pending?.kind ?? "")) || control.pending?.id != draft.request
        || control.pending?.detail != draft.detail {
        elicitationDrafts[selected] = nil
      }
    }
  }
  @ObservationIgnored private var elicitationDrafts: [Int64: ElicitationDraft] = [:]

  func elicitationDraft(task: Int64, prompt: ApprovalPrompt) -> ElicitationDraft {
    if let draft = elicitationDrafts[task], draft.request == prompt.id, draft.detail == prompt.detail { return draft }
    let draft = ElicitationDraft(request: prompt.id, detail: prompt.detail)
    elicitationDrafts[task] = draft
    return draft
  }
  var report: TaskUsageReport?
  @ObservationIgnored private var reportRevision: Int64?
  var selectionRevision: UInt64 = 0
  var selected: Int64?
  // The workspace reports the task actually on screen, excluding other screens.
  var displayedTask: Int64?
  @ObservationIgnored private var pendingNotificationTask: Int64?
  var thread = ThreadStore()
  var trunk: [TrunkEntry] { thread.items }
  // Right pane: where the task works and what it changed. Changes reload only
  // when a chapter ends or the task opens, not on every poll.
  private(set) var workspace: WorkspaceLocation?
  private(set) var changes: WorkspaceChanges?
  // Why the latest read of the changes failed; the last list stays on screen.
  private(set) var changesError: String?
  @ObservationIgnored private var changesKey: String?
  // The Files tab lists the workspace only while it shows, on the same
  // revisions as the changes. A preview reads one file when it is opened.
  private(set) var files: WorkspaceTree?
  private(set) var filesError: String?
  @ObservationIgnored private var filesKey: String?
  @ObservationIgnored var filesShown = false {
    didSet {
      guard filesShown, !oldValue, let control else { return }
      loadFiles(session: control.session)
    }
  }
  // Each panel tile that shows a file has its own preview, by tile id.
  private(set) var previews: [Int: FilePreview] = [:]
  // Tiles whose file was just opened from the thread; its lines arrive one by one.
  private(set) var arriving: Set<Int> = []
  // Told when the user opens or closes a file, so the panel can remember it.
  @ObservationIgnored var previewsChosen: ((Int64, [Int: FilePreview]) -> Void)?
  private var executionMembers: [String: (name: String, symbol: RoleSymbol)] = [:]
  // The open task's crew and Lead model, shown under the message box.
  private(set) var taskCrew: TaskCrew?
  @ObservationIgnored private var executionLoaded: Int64?
  var error: String? { didSet { errorOpensSettings = false } }
  // The error is about folder access, which System Settings grants.
  var errorOpensSettings = false
  var busy = false
  var connected = false
  var closing = false
  var opened = false
  private(set) var startupFailure: String?
  private(set) var dataDirectory: URL?
  var attachmentDrafts: [Int64: [TaskAttachment]] = [:]
  var attachments: [TaskAttachment] {
    get { selected.flatMap { attachmentDrafts[$0] } ?? [] }
    set { if let selected { attachmentDrafts[selected] = newValue } }
  }
  var newAttachments: [TaskAttachment] = []
  var attachmentDraftID = UUID()
  var draft = ""
  var detail = ""
  var detailTitle = ""
  var showDetail = false
  // Set for the full diff, shown as colored patches instead of raw text.
  var detailChanges: WorkspaceChanges?
  var taskPlan: TaskPlanData?
  var archive: ArchiveReply?
  var project = ""
  var newRequest = ""
  // The new task's crew; nil means the user's default crew.
  var newChoice: CrewChoice? {
    didSet { if case .team(let id) = newChoice { UserDefaults.standard.set(id, forKey: "lastTeam") } else { UserDefaults.standard.set(0, forKey: "lastTeam") } }
  }
  // The draft that "새 작업" set aside, restorable once while the new one is empty.
  private(set) var previousDraft: NewTaskDraft?
  var selectedTeam: Int64 = 0
  // Empty means the repository's default branch, resolved when the task is created.
  var base = ""
  // The one background creation the host allows; kept across navigation.
  private(set) var creation: TaskCreation?
  // One-line notes about how a task started, such as a failed fetch.
  var startNotices: [Int64: String] = [:]
  var projectInfo: ProjectInfoReply?
  // Follow-ups sent while work runs, oldest first, until the core delivers them.
  private(set) var queued: [QueuedMessage] = []
  struct QueuedMessage: Equatable, Identifiable {
    let id: Int64
    let text: String
    // The core decides; a message about to be delivered can refuse changes.
    let editable: Bool
  }
  private let native: any NativeCalling
  init(native: any NativeCalling = NativeClient()) {
    self.native = native
    let id = UserDefaults.standard.integer(forKey: "lastTeam")
    if id > 0 { newChoice = .team(Int64(id)) }
    project = UserDefaults.standard.string(forKey: "lastFolder") ?? ""
  }
  @ObservationIgnored private var generation = 0
  @ObservationIgnored private var visible = false
  @ObservationIgnored private var reattachRequested = false
  @ObservationIgnored private var drafts: [Int64: String] = [:]
  @ObservationIgnored private var roleQuestionDrafts: [Int64: [String: String]] = [:]
  // Set once the user picks a folder or No folder; until then the first project is used.
  private var projectChosen = false
  @ObservationIgnored private var creationDone: (request: String, done: @MainActor @Sendable () -> Void)?
  @ObservationIgnored private var creationPolling = false
  @ObservationIgnored private var creationRetry: Task<Void, Never>?
  @ObservationIgnored private var creationRetryDelay: Double = 1
  @ObservationIgnored private var creationReadyAt = ContinuousClock.now
  @ObservationIgnored private var quitWait: Task<Void, Never>?
  @ObservationIgnored private var messageReceipts: [Int64: (text: String, reply: Int64?, id: String)] = [:]

  // Project tasks and chats, newest page first, then any older pages the user
  // loaded. A task still being created cannot be opened or trashed yet.
  var taskRows: [TaskRow] {
    let reserved = creation?.active == true ? creation?.progress?.task_id : nil
    let first = (home?.tasks ?? []) + (home?.chats ?? [])
    let shown = Set(first.map(\.id))
    return (first + older.rows.filter { !shown.contains($0.id) }).filter { $0.id != reserved }
  }
  // Chats run in a workspace Bremen manages; their project path is internal.
  func isChat(_ id: Int64?) -> Bool {
    guard let id else { return false }
    return home?.chats.contains { $0.id == id } == true || older.chats.contains(id)
      || search?.chats.contains(id) == true
  }
  // Matches keep their order; rows the Home pages also hold show their fresher status.
  var searchRows: [TaskRow] {
    let fresh = Dictionary(taskRows.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
    return (search?.rows ?? []).map { fresh[$0.id] ?? $0 }
  }
  func searchTasks(_ query: String) {
    let query = query.trimmingCharacters(in: .whitespaces)
    guard !query.isEmpty else {
      search = nil
      return
    }
    // The previous matches stay on screen until the new ones arrive.
    if search == nil { search = TaskSearch(query: query) } else { search?.query = query; search?.loading = true }
    readMatches(query, before: nil)
  }
  func loadMoreMatches() {
    guard let search, search.more, !search.loading else { return }
    self.search?.loading = true
    readMatches(search.query, before: search.cursor)
  }
  private func readMatches(_ query: String, before: Int64?) {
    native.call(NativeRequests.SearchTasks(query: query, before: before)) { [weak self] result in
      // A reply for an earlier query or a closed search is dropped.
      guard let self, self.search?.query == query else { return }
      self.search?.loading = false
      switch result {
      case .success(let page):
        if before == nil { self.search = TaskSearch(query: query, loading: false, answered: true) }
        self.search?.rows += page.tasks + page.chats
        self.search?.chats.formUnion(page.chats.map(\.id))
        self.search?.cursor = page.next_before
        self.search?.more = page.tasks.count + page.chats.count >= Self.homePage
      case .failure(let failure): self.failed(failure)
      }
    }
  }
  // A full page may have more behind it; Home pages hold 50 tasks and chats together.
  var hasOlderTasks: Bool {
    guard let home else { return false }
    return older.pages == 0 ? home.tasks.count + home.chats.count >= Self.homePage : older.more
  }
  static let homePage = 50
  func loadOlderTasks() {
    guard !older.loading else { return }
    readOlderPage {}
  }
  // Trash and restore change which tasks the loaded pages hold; read them again.
  private func reloadOlderTasks() {
    if let query = search?.query { searchTasks(query) }
    let pages = older.pages
    guard pages > 0 else { return }
    older = OlderTasks()
    func next(_ left: Int) { if left > 0 { readOlderPage { next(left - 1) } } }
    next(pages)
  }
  private func readOlderPage(then done: @escaping @MainActor @Sendable () -> Void) {
    guard opened && !closing, older.pages == 0 || older.more,
      let cursor = older.pages == 0 ? home?.next_before : older.cursor
    else { return }
    older.loading = true
    native.call(NativeRequests.Home(before: cursor)) { [weak self] result in
      guard let self else { return }
      self.older.loading = false
      switch result {
      case .success(let page):
        self.older.rows += page.tasks + page.chats
        self.older.chats.formUnion(page.chats.map(\.id))
        self.older.cursor = page.next_before
        self.older.pages += 1
        self.older.more = page.tasks.count + page.chats.count >= Self.homePage
        done()
      case .failure(let failure): self.failed(failure)
      }
    }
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

  // Accounts whose usage the core is reading, and ones asked for but not yet listed.
  var refreshingUsage: Set<UsageAccount> { Set(home?.usage_refreshing ?? []).union(usageAsked) }
  private var usageAsked: Set<UsageAccount> = []
  /// The shared rule for every usage screen: read again what is older than
  /// UsageAge.fresh, or everything shown when the user asks. Reads run in the
  /// background and never mark the model busy.
  @ObservationIgnored private var usageSchedule = UsageReadSchedule()
  @ObservationIgnored private var appActive = NSApplication.shared.isActive

  func activityChanged(_ active: Bool) {
    appActive = active
    scheduleRefresh()
  }

  private var usageAccounts: [UsageAccount] {
    Array(Set((home?.clients ?? []).compactMap { client in
      client.account.map { UsageAccount(provider: ProviderDirectory.usage(client.provider), account: $0) }
    }))
  }
  private var scheduledUsage: [ProviderUsage] {
    let accounts = Set(usageAccounts)
    return (home?.usage ?? []).filter { accounts.contains(UsageAccount(provider: $0.provider, account: $0.account)) }
  }
  private func usageDue(_ key: UsageAccount, now: Double) -> Double {
    let observed = home?.usage.first { $0.provider == key.provider && $0.account == key.account }?.observedMS
    return usageSchedule.due(key, observed: observed, now: now)
  }
  private var nextUsageRead: ContinuousClock.Instant? {
    guard visible && appActive else { return nil }
    let now = Date().timeIntervalSince1970 * 1000
    guard let due = usageAccounts.filter({ !refreshingUsage.contains($0) })
      .map({ usageDue($0, now: now) }).min() else { return nil }
    return .now + .milliseconds(due - now)
  }
  func refreshUsage(_ usages: [ProviderUsage], force: Bool = false) {
    guard opened && !closing else { return }
    let now = Date().timeIntervalSince1970 * 1000
    var keys = usages.map { UsageAccount(provider: $0.provider, account: $0.account) }
    let read = Set((home?.usage ?? []).map { UsageAccount(provider: $0.provider, account: $0.account) })
    keys += usageAccounts.filter { !read.contains($0) && !keys.contains($0) }
    for key in keys where !refreshingUsage.contains(key) {
      let observed = usages.first { $0.provider == key.provider && $0.account == key.account }?.observedMS
      guard force || usageSchedule.due(key, observed: observed, now: now) <= now else { continue }
      usageSchedule.begin(key, now: now)
      usageAsked.insert(key)
      native.call(NativeRequests.RefreshUsage(provider: key.provider, account: key.account)) { [weak self] result in
        guard let self else { return }
        self.usageAsked.remove(key)
        if case .success(let value) = result, !self.closing { self.updateHome(value) }
        self.scheduleRefresh()
      }
    }
  }

  func usageReadHelp(_ usage: ProviderUsage) -> String {
    home?.usage_failures?.first { $0.provider == usage.provider && $0.account == usage.account }?.reason ?? ""
  }

  func usage(for identity: ModelIdentity) -> ProviderUsage? {
    guard let saved = home?.usage.first(where: {
      $0.provider == identity.provider && $0.account == identity.account
    }) else { return nil }
    return ProviderUsage(
      provider: saved.provider, account: saved.account, plan: saved.plan,
      windows: saved.windows.filter { $0.product == identity.product && $0.applies(to: identity.model) })
  }

  func open() {
    guard !busy, !opened, !closing else { return }
    let root: URL
    if let value = ProcessInfo.processInfo.environment["DESKTOP_APP_DATA"] {
      root = URL(fileURLWithPath: value, isDirectory: true)
    } else {
      root = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        .appendingPathComponent(Product.storageID, isDirectory: true)
    }
    dataDirectory = root
    error = nil
    busy = true
    native.call(NativeRequests.Open(directory: root.path)) {
      [weak self] result in
      guard let self else { return }
      self.finishedRequest()
      switch result {
      case .success(let home):
        self.opened = true
        self.startupFailure = nil
        self.scheduleCLICheck()
        self.updateHome(home)
        self.refreshUsage(self.scheduledUsage, force: true)
        self.startObserving()
        self.openPendingNotificationTask()
      case .failure(let failure): self.startupFailure = failure.message
      }
    }
  }

  func shown() {
    visible = true
    if opened {
      checkCLIVersions()
      refreshHome()
      if !openPendingNotificationTask() {
        if busy { reattachRequested = true } else if let selected { openTask(selected) }
      }
      startObserving()
    }
  }
  func detached() {
    visible = false
    displayedTask = nil
    generation += 1
    connected = false
    needsReattach = true
    rememberDrafts()
    taskRefresh.needed = false
    native.call(NativeRequests.Detach()) { _ in }
  }
  private func finishedRequest() {
    busy = false
    if pendingNotificationTask != nil {
      // Let the completion apply its result and enqueue any chained writes first.
      Task { [weak self] in self?.openPendingNotificationTask() }
    } else if reattachRequested && visible && !closing {
      reattachRequested = false
      refreshHome()
      if let selected { openTask(selected) }
    }
    scheduleRefresh()
  }
  private func startObserving() {
    guard opened && !closing else { return }
    if !observing {
      observing = true
      native.setChangeHandler { [weak self] in self?.requestRefresh($0) }
    }
    requestRefresh(.all)
  }
  private func requestRefresh(_ hints: ChangeHints = .task) {
    guard opened && !closing else { return }
    if hints.contains(.task) {
      pollCreation()
      if visible && selected != nil { taskRefresh.needed = true }
    }
    if hints.contains(.home) { homeRefresh.needed = true }
    if hints.contains(.storage) { storageRefresh.needed = true }
    scheduleRefresh()
  }
  private func scheduleRefresh() {
    guard opened && !closing && !busy else { return }
    let reads = [homeRefresh, storageRefresh]
      + (visible && selected != nil ? [taskRefresh] : [])
      + (visible && connected && control != nil ? [changesRefresh, executionRefresh, filesRefresh] : [])
    let deadlines = reads.filter({ $0.needed && !$0.inFlight }).map(\.readyAt) + [nextUsageRead].compactMap { $0 }
    guard let due = deadlines.min() else { return }
    let deadline = max(due, .now + .milliseconds(100))
    if let scheduled = refreshDeadline, scheduled <= deadline { return }
    refreshTimer?.cancel()
    refreshDeadline = deadline
    // One timer and at most one outstanding read of each scope. Failed reads
    // back off independently; a missing task view cannot freeze the app summary.
    refreshTimer = Task { [weak self] in
      do { try await ContinuousClock().sleep(until: deadline) } catch { return }
      guard let self, !Task.isCancelled else { return }
      self.refreshTimer = nil
      self.refreshDeadline = nil
      guard self.opened && !self.closing && !self.busy else { return }
      if self.visible && self.appActive { self.refreshUsage(self.scheduledUsage) }
      if self.homeRefresh.ready { self.readHome() }
      if self.storageRefresh.ready { self.readStorage() }
      if self.taskRefresh.ready && self.visible { self.poll() }
      if self.visible && self.connected, let selected = self.selected, let control = self.control {
        if self.changesRefresh.ready { self.loadChanges(session: control.session) }
        if self.filesRefresh.ready { self.loadFiles(session: control.session) }
        if self.executionRefresh.ready { self.loadExecution(selected, session: control.session) }
      }
      self.scheduleRefresh()
    }
  }
  private func readStorage() {
    storageRefresh.begin()
    native.call(NativeRequests.Storage()) { [weak self] result in
      guard let self else { return }
      self.storageRefresh.finish(success: result.isSuccess)
      guard !self.closing else { return }
      if case .success(let value) = result {
        self.storage = value
        // A pass may have removed tasks that were waiting to be deleted.
        if self.trash?.tasks.contains(where: \.removing) == true { self.refreshTrash() }
      }
      self.scheduleRefresh()
    }
  }
  private func updateHome(_ value: HomeReply) {
    ProviderDirectory.connections = value.connections ?? []
    home = value
    storage = value.storage
    if selectedTeam == 0 { selectedTeam = value.default_team.id }
    if !projectChosen { selectProject(project) }
  }
  /// Read the project's branches; a new project starts from its default branch.
  func selectProject(_ path: String) {
    projectChosen = true
    if project != path { base = "" }
    project = path
    UserDefaults.standard.set(path, forKey: "lastFolder")
    projectInfo = nil
    guard opened && !closing && !path.isEmpty else { return }
    native.call(NativeRequests.ProjectInfo(project: path)) { [weak self] result in
      guard let self, self.project == path else { return }
      switch result {
      case .success(let info):
        if self.errorOpensSettings { self.error = nil }
        guard info.git != nil else {
          self.project = ""
          UserDefaults.standard.set("", forKey: "lastFolder")
          self.error = "Choose a Git repository folder."
          return
        }
        self.projectInfo = info
        if !(info.git?.branches.contains { $0.reference == self.base } ?? false) { self.base = "" }
      case .failure(let failure):
        self.failed(failure)
        // Ask again once the user has answered macOS.
        if failure.folderAccess == "pending" {
          Task {
            try? await Task.sleep(for: .seconds(2), clock: .suspending)
            if self.project == path && self.projectInfo == nil { self.selectProject(path) }
          }
        }
      }
    }
  }
  // A new task without a folder starts as a chat.
  func selectNoFolder() { selectProject("") }
  func setNotifications(_ preferences: NotificationPreferences) {
    submit(NativeRequests.SetNotifications(notifications: preferences)) { self.updateHome($0) }
  }
  func renameProject(_ path: String, to name: String?) {
    submit(NativeRequests.RenameProject(project: path, name: name)) { self.updateHome($0) }
  }
  func setProjectHidden(_ path: String, _ hidden: Bool) {
    submit(NativeRequests.SetProjectHidden(project: path, hidden: hidden)) { self.updateHome($0) }
  }
  func refreshHome(before: Int64? = nil) {
    guard opened && !closing else { return }
    homeBefore = before
    homeRefresh.needed = true
    if !homeRefresh.inFlight { readHome() }
  }
  private func readHome() {
    homeRefresh.begin()
    let before = homeBefore
    native.call(NativeRequests.Home(before: before)) { [weak self] result in
      guard let self else { return }
      self.homeRefresh.finish(success: result.isSuccess)
      guard !self.closing else { return }
      if before == self.homeBefore {
        switch result {
        case .success(let value): self.updateHome(value)
        case .failure(let failure): self.failed(failure)
        }
      }
      self.scheduleRefresh()
    }
  }
  // Preserve a notification click while the window reopens or a request finishes.
  func openNotificationTask(_ id: Int64) {
    guard !closing else { return }
    pendingNotificationTask = id
    openPendingNotificationTask()
  }
  @discardableResult
  private func openPendingNotificationTask() -> Bool {
    guard opened && visible && !busy && !closing, let id = pendingNotificationTask else { return false }
    pendingNotificationTask = nil
    reattachRequested = false
    let prepared = taskRows.first { $0.id == id }?.prepared ?? true
    openTask(id, prepare: !prepared)
    return true
  }
  private func rememberDrafts() {
    guard let selected else { return }
    drafts[selected] = draft
    let questions = thread.questionDrafts
    roleQuestionDrafts[selected] = questions.isEmpty ? nil : questions
  }
  func openTask(_ id: Int64, prepare: Bool = false) {
    guard !busy && !closing else { return }
    rememberDrafts()
    historyLoading = false
    selected = id
    selectionRevision &+= 1
    draft = drafts[id] ?? ""
    generation += 1
    let epoch = generation
    needsReattach = false
    taskRefresh.resetRetry()
    changesRefresh.resetRetry()
    executionRefresh.resetRetry()
    connected = false
    busy = true
    control = nil
    report = nil
    reportRevision = nil
    thread = ThreadStore(questionDrafts: roleQuestionDrafts[id] ?? [:])
    workspace = nil
    changes = nil
    changesError = nil
    changesKey = nil
    files = nil
    filesError = nil
    filesKey = nil
    previews = [:]
    executionMembers = [:]
    taskCrew = nil
    executionLoaded = nil
    let completion: @MainActor @Sendable (Result<TaskViewReply, NativeFailure>) -> Void = {
      [weak self] result in
      guard let self else { return }
      self.finishedRequest()
      guard self.generation == epoch && self.visible && !self.closing else { return }
      switch result {
      case .success(let value): self.applyView(value)
      case .failure(let failure):
        self.failed(failure)
        self.needsReattach = true
        self.taskRefresh.finish(success: false)
        self.scheduleRefresh()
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
    if control != value { control = value }
    connected = true
  }
  private func applyReport(_ value: TaskUsageReport?, revision: Int64?) {
    if let value, report != value { report = value }
    reportRevision = revision
  }
  private func applyThread(_ batch: ThreadBatch) {
    let waiting = batch.queued.map {
      QueuedMessage(id: $0.message_id, text: $0.text ?? "", editable: $0.editable)
    }
    let delivered = queued.first.map { first in !waiting.contains { $0.id == first.id } } ?? false
    let motion = trunk.isEmpty ? nil : delivered ? Motion.spring : waiting.count > queued.count ? Motion.ease : nil
    let publish = {
      if waiting != self.queued { self.queued = waiting }
      self.thread.apply(batch, as: self.thread.opened ? .changes : .open)
    }
    if let motion { withAnimation(motion, publish) } else { publish() }
  }
  private var currentChangesKey: String? {
    selected.map { "\($0)-\(thread.changesRevision)" }
  }
  private func loadChanges(session: String) {
    guard let selected, let key = currentChangesKey, changesKey != key else {
      changesRefresh.needed = false
      return
    }
    changesRefresh.needed = true
    guard changesRefresh.ready && !closing else { scheduleRefresh(); return }
    changesRefresh.begin()
    let epoch = generation
    native.call(NativeRequests.Diff(task_id: selected, session: session)) { [weak self] result in
      guard let self else { return }
      self.changesRefresh.inFlight = false
      defer { self.scheduleRefresh() }
      guard self.generation == epoch && !self.closing else {
        self.changesRefresh.needed = true
        return
      }
      self.changesRefresh.finish(success: result.isSuccess)
      guard key == self.currentChangesKey else { self.changesRefresh.needed = true; return }
      switch result {
      case .success(let value):
        self.changesKey = key
        if self.changes != value { self.changes = value }
        if self.changesError != nil { self.changesError = nil }
      case .failure(let failure):
        if self.changesError != failure.message { self.changesError = failure.message }
      }
    }
  }
  private func loadFiles(session: String) {
    guard filesShown, let selected, let key = currentChangesKey, filesKey != key else {
      filesRefresh.needed = false
      return
    }
    filesRefresh.needed = true
    guard filesRefresh.ready && !closing else { scheduleRefresh(); return }
    filesRefresh.begin()
    let epoch = generation
    native.call(NativeRequests.Files(task_id: selected, session: session)) { [weak self] result in
      guard let self else { return }
      self.filesRefresh.inFlight = false
      defer { self.scheduleRefresh() }
      guard self.generation == epoch && !self.closing else {
        self.filesRefresh.needed = true
        return
      }
      self.filesRefresh.finish(success: result.isSuccess)
      guard key == self.currentChangesKey else { self.filesRefresh.needed = true; return }
      if case .failure(let failure) = result { self.filesError = failure.message }
      if case .success(let value) = result {
        self.filesKey = key
        self.filesError = nil
        if self.files != value { self.files = value }
        // Open files are read again when the workspace moved on.
        for (tile, preview) in self.previews {
          if case .loaded(let content) = preview {
            self.openFile(content.path, name: content.display_path, tile: tile, quietly: true)
          }
        }
      }
    }
  }
  func openFile(_ path: [UInt8], name: String, tile: Int, quietly: Bool = false) {
    guard let selected, let control else { return }
    if !quietly {
      arriving.remove(tile)
      previews[tile] = .loading(path: path, name: name)
      previewsChosen?(selected, previews)
    }
    let epoch = generation
    native.call(NativeRequests.ReadFile(task_id: selected, session: control.session, path: path)) {
      [weak self] result in
      guard let self, self.generation == epoch, self.previews[tile]?.path == path else { return }
      switch result {
      case .success(let content): if self.previews[tile] != .loaded(content) { self.previews[tile] = .loaded(content) }
      case .failure(let failure): self.previews[tile] = .failed(path: path, name: name, message: failure.message)
      }
    }
  }
  func closeFile(tile: Int) {
    previews[tile] = nil
    if let selected { previewsChosen?(selected, previews) }
  }
  // A file dragged or split into a panel tile.
  func open(_ item: PaneDrag, tile: Int) {
    switch item {
    case .file(let path, let name): openFile(path, name: name, tile: tile)
    case .threadFile(let path): openFile(atPath: path, tile: tile)
    case .tile: break
    }
  }
  // A path from the thread, absolute or relative to the workspace.
  func openFile(atPath path: String, tile: Int) {
    guard let relative = Self.relative(path, in: workspace?.path) else {
      previews[tile] = .failed(path: Array(path.utf8), name: path, message: "The file is outside the task's folder")
      return
    }
    openFile(Array(relative.utf8), name: relative, tile: tile)
    arriving.insert(tile)
  }
  nonisolated static func relative(_ path: String, in root: String?) -> String? {
    var path = path
    if path.hasPrefix("/") {
      guard let root, path.hasPrefix(root + "/") else { return nil }
      path = String(path.dropFirst(root.count + 1))
    }
    while path.hasPrefix("./") { path = String(path.dropFirst(2)) }
    return path.isEmpty ? nil : path
  }
  private func loadExecution(_ id: Int64, session: String) {
    guard executionLoaded != id else { executionRefresh.needed = false; return }
    executionRefresh.needed = true
    guard executionRefresh.ready && !closing else { scheduleRefresh(); return }
    executionRefresh.begin()
    let epoch = generation
    native.call(NativeRequests.TaskExecution(task_id: id, session: session)) { [weak self] result in
      guard let self else { return }
      self.executionRefresh.inFlight = false
      defer { self.scheduleRefresh() }
      guard self.generation == epoch && !self.closing else {
        self.executionRefresh.needed = true
        return
      }
      self.executionRefresh.finish(success: result.isSuccess)
      guard case .success(let snapshot) = result else {
        return
      }
      self.executionLoaded = id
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
    }
  }
  // An answer that clears the question flies from its option into the thread.
  private func applyView(_ value: TaskViewReply) {
    if control?.question != nil, value.control.question == nil, !trunk.isEmpty {
      withAnimation(Motion.spring) { applyViewNow(value) }
    } else {
      applyViewNow(value)
    }
  }
  // No suspension between assignments: SwiftUI observes the changed properties
  // together in this main-actor update, inside the caller's animation transaction.
  private func applyViewNow(_ value: TaskViewReply) {
    applyState(value.control, storage: value.storage)
    applyReport(value.report, revision: value.report_revision)
    applyThread(value.thread)
    if let selected { loadExecution(selected, session: value.control.session) }
    if workspace != value.workspace { workspace = value.workspace }
    loadChanges(session: value.control.session)
    loadFiles(session: value.control.session)
  }
  private func failed(
    _ failure: NativeFailure, formError: (@MainActor @Sendable (String) -> Void)? = nil
  ) {
    if failure.invalidResponse {
      connected = false
      needsReattach = true
      if visible && selected != nil { taskRefresh.needed = true; scheduleRefresh() }
    }
    if let formError { formError(failure.message) } else {
      error = failure.message
      errorOpensSettings = failure.folderAccess != nil
    }
  }
  func poll() {
    pollCreation()
    guard visible && opened && !closing && !busy && !taskRefresh.inFlight else { return }
    if let selected, needsReattach || control == nil {
      reconnectTask(selected)
    } else if let selected, let control {
      readUpdate(NativeRequests.Poll(task_id: selected, session: control.session, since_revision: thread.headRevision, report_revision: reportRevision))
      {
        $0.applyView($1)
      }
    } else {
      taskRefresh.needed = false
    }
  }
  // Reattach only the view. Never replay execution, preparation or approvals.
  private func reconnectTask(_ id: Int64) {
    taskRefresh.begin()
    let epoch = generation
    native.call(NativeRequests.OpenTask(task_id: id)) { [weak self] result in
      guard let self else { return }
      self.taskRefresh.inFlight = false
      guard self.generation == epoch && self.visible && !self.closing else {
        self.scheduleRefresh()
        return
      }
      self.taskRefresh.finish(success: result.isSuccess)
      switch result {
      case .success(let value):
        self.needsReattach = false
        if self.thread.opened {
          self.applyState(value.control, storage: value.storage)
          self.applyReport(value.report, revision: value.report_revision)
          self.taskRefresh.needed = true // Catch up from the last applied thread revision.
        } else { self.applyView(value) }
      case .failure(let failure): self.failed(failure)
      }
      self.scheduleRefresh()
    }
  }
  private func readUpdate<Request: NativeRequest>(
    _ request: Request,
    apply: @escaping @MainActor @Sendable (AppModel, Request.Reply) -> Void
  ) {
    taskRefresh.begin()
    let epoch = generation
    native.call(request) { [weak self] result in
      guard let self else { return }
      self.taskRefresh.inFlight = false
      defer { self.scheduleRefresh() }
      guard self.generation == epoch && self.visible && !self.closing else { return }
      self.taskRefresh.finish(success: result.isSuccess)
      switch result {
      case .success(let value): apply(self, value)
      case .failure(let failure):
        self.connected = false
        self.needsReattach = true
        self.failed(failure)
      }
    }
  }
  enum Action {
    case run, cancel, recover, reconcileWorkspace
    case respond(Bool)
    case respondElicitation(ElicitationDecision, JSON?)
    case answerLimit(LimitChoice)
  }
  // A task role's saved name and mark, from the attempts seen in this task.
  // The task's pinned crew names every role, including ones that have not run yet.
  // The effort the task's crew pins for a role, nil for the Lead, while it runs
  // the model the crew gave it; a model switched at a limit has none to show.
  func taskEffort(role: String?, model: String) -> Effort? {
    let member = taskCrew?.members.first { role == nil ? $0.lead : $0.name == role }
    guard let member, member.model?.model == model else { return nil }
    return member.effort
  }
  func roleLabel(_ id: String) -> (name: String, symbol: RoleSymbol?) {
    if let member = executionMembers[id] { return (member.name, member.symbol) }
    if let role = thread.entries.values.lazy.compactMap({ $0.render.role }).first(where: { $0.id == id }) {
      return (role.name ?? id, role.symbol)
    }
    return (id, nil)
  }
  func askRole(_ attempt: Int64, text: String) {
    guard canAct, let selected, let control, control.can_ask_role == true else { return }
    let action = TaskAction.askRole(session: control.session, revision: control.revision,
      workflow: control.workflow_revision, attempt: attempt, text: text)
    busy = true
    error = nil
    let epoch = generation
    native.call(NativeRequests.Action(task_id: selected, action: action)) { [weak self] result in
      guard let self else { return }
      self.finishedRequest()
      switch result {
      case .success(let value):
        let id = "branch-\(attempt)"
        if self.roleQuestionDrafts[selected]?[id]?.trimmingCharacters(in: .whitespacesAndNewlines) == text {
          self.roleQuestionDrafts[selected]?[id] = nil
        }
        if self.selected == selected {
          let row = self.thread.row(id)
          if row.questionDraft.trimmingCharacters(in: .whitespacesAndNewlines) == text { row.questionDraft = "" }
        }
        guard !self.closing && self.generation == epoch && self.visible else { return }
        self.control = value.control
        self.poll()
      case .failure(let failure):
        if !self.closing && self.generation == epoch && self.visible { self.failed(failure) }
      }
    }
  }
  func action(_ name: Action) {
    guard canAct, let selected, let control else { return }
    let action: TaskAction
    switch name {
    case .run:
      action = .run(
        session: control.session, revision: control.revision, workflow: control.workflow_revision)
    case .reconcileWorkspace:
      guard let checkpoint = control.workspace_conflict else { return }
      action = .reconcileWorkspace(session: control.session, revision: control.revision,
        workflow: control.workflow_revision, checkpoint: checkpoint)
    case .cancel:
      action = .cancel(session: control.session, revision: control.revision,
        workflow: control.workflow_revision, owner: control.recovery)
    case .recover:
      guard let owner = control.recovery else { return }
      action = .recover(
        session: control.session, revision: control.revision, workflow: control.workflow_revision,
        owner: owner)
    case .respond(let accept):
      guard let prompt = control.pending else { return }
      action = .respond(
        session: control.session, revision: control.revision, request: prompt.id, accept: accept)
    case .respondElicitation(let decision, let content):
      guard let prompt = control.pending, ["mcp_elicitation", "codex_user_input"].contains(prompt.kind) else { return }
      action = .respondElicitation(
        session: control.session, revision: control.revision, request: prompt.id, decision: decision,
        content: decision == .accept ? content : nil)
    case .answerLimit(let choice):
      guard control.limit_question != nil else { return }
      action = .answerLimit(
        session: control.session, revision: control.revision, workflow: control.workflow_revision,
        choice: choice)
    }
    submit(NativeRequests.Action(task_id: selected, action: action), taskScoped: true) {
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
    , taskScoped: true) {
      self.control = $0.control
      self.poll()
    }
  }
  func deleteQueued(_ message: QueuedMessage) {
    guard let selected, let control, message.editable else { return }
    submit(NativeRequests.Action(task_id: selected, action: .deletePendingMessage(
      session: control.session, id: message.id, expectedText: message.text))
    , taskScoped: true) {
      self.control = $0.control
      self.poll()
    }
  }
  func sendMessage() { send(draft + attachmentText(attachments), composedDraft: draft) }
  func answer(_ option: QuestionOption) { send(option.label) }
  // A chosen option answers exactly like typing its label; the draft stays as it is.
  private func send(_ text: String, composedDraft: String? = nil) {
    guard canAct, let selected, let control,
      !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    else { return }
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
        let draftText = composedDraft ?? text
        if self.drafts[selected] == draftText { self.drafts[selected] = "" }
        if self.selected == selected && self.draft == draftText {
          self.draft = ""
          if composedDraft != nil { self.attachmentDrafts[selected] = nil }
        }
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
    _ request: Request, taskScoped: Bool = false,
    onFailure: (@MainActor @Sendable () -> Void)? = nil,
    formError: (@MainActor @Sendable (String) -> Void)? = nil,
    success: @escaping @MainActor @Sendable (Request.Reply) -> Void
  ) {
    guard !busy && !closing else { return }
    busy = true
    error = nil
    let epoch = generation
    native.call(request) { [weak self] result in
      guard let self else { return }
      self.finishedRequest()
      guard !self.closing && (!taskScoped || (self.generation == epoch && self.visible)) else { return }
      switch result {
      case .success(let data): success(data)
      case .failure(let failure):
        self.failed(failure, formError: formError)
        onFailure?()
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
        self.cliRecoveries.removeValue(forKey: provider)
        self.updateHome(value)
        self.connected = false
        if let selected = self.selected, self.visible { self.openTask(selected) }
      case .failure(let failure):
        self.cliConnectionErrors[provider] = failure.message
        self.cliRecoveries[provider] = failure.cliRecovery
        self.failed(failure)
      }
    }
  }
  /// Save per-window ceilings keyed by policy provider (openai, anthropic,
  /// google). One request runs at a time, so providers are saved in sequence.
  func setLimits(_ changes: [(provider: String, account: String?, limits: [String: Double])]) {
    guard let first = changes.first, !closing else { return }
    guard !busy else {
      error = "Usage cap wasn't saved. Another request is in progress. Try again."
      return
    }
    let client =
      ProviderDirectory.info(first.provider)?.provider ?? first.provider
    submit(NativeRequests.SetLimits(provider: client, account: first.account, limits: first.limits)) {
      self.updateHome($0)
      self.setLimits(Array(changes.dropFirst()))
    }
  }
  // Progress arrives in Home on change notifications; the first cap applies
  // only to a new account and can be changed under usage limits afterwards.
  // A chosen executable replaces the search for this connection.
  func beginConnection(_ provider: String, account: String? = nil, executable: String? = nil) {
    submit(NativeRequests.BeginConnection(
      provider: provider, account: account, executable: executable, max_percent: 100)) {
      self.updateHome($0)
    }
  }
  // Registers another account under its own CLI profile; retrying passes that profile.
  func beginAccountLogin(
    _ provider: String, label: String, profile: String? = nil,
    formError: (@MainActor @Sendable (String) -> Void)? = nil,
    done: @escaping @MainActor @Sendable () -> Void = {}
  ) {
    submit(NativeRequests.BeginAccountLogin(provider: provider, label: label, profile: profile), formError: formError) {
      self.updateHome($0)
      done()
    }
  }
  // A connected login is named by its account, a registration awaiting login by its profile.
  func renameAccount(
    _ client: ClientConfiguration, to label: String,
    formError: (@MainActor @Sendable (String) -> Void)? = nil,
    done: @escaping @MainActor @Sendable () -> Void = {}
  ) {
    submit(NativeRequests.RenameAccount(
      provider: client.provider, account: client.account,
      profile: client.account == nil ? client.profile : nil, label: label),
      formError: formError) {
      self.updateHome($0)
      done()
    }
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
  private func checkCLIVersions() {
    guard opened && !closing else { return }
    native.call(NativeRequests.CheckCLIVersions()) { [weak self] result in
      if case .success(let home) = result { self?.updateHome(home) }
    }
  }
  // One sleeping task, no resident polling or model calls. The core also gates
  // repeated foreground notifications to one automatic check per day.
  private func scheduleCLICheck() {
    cliCheckTimer?.cancel()
    cliCheckTimer = Task { [weak self] in
      while !Task.isCancelled {
        do { try await Task.sleep(for: .seconds(24 * 60 * 60)) } catch { return }
        guard let self else { return }
        self.checkCLIVersions()
      }
    }
  }
  func prepareCLIUpdate(_ recovery: CLIRecovery, ready: @escaping @MainActor @Sendable (CLIUpdatePlan) -> Void) {
    submit(NativeRequests.PrepareCLIUpdate(provider: recovery.provider, account: recovery.account,
      profile: recovery.profile, executable: recovery.executable), success: ready)
  }
  func prepareCLIUpdate(_ client: ClientConfiguration, ready: @escaping @MainActor @Sendable (CLIUpdatePlan) -> Void) {
    submit(NativeRequests.PrepareCLIUpdate(provider: client.provider, account: client.account,
      profile: client.profile, executable: client.executable), success: ready)
  }
  func confirmCLIUpdate(_ plan: CLIUpdatePlan) {
    submit(NativeRequests.ConfirmCLIUpdate(confirmation: plan.confirmation)) { self.updateHome($0) }
  }
  func cancelCLIUpdate() {
    submit(NativeRequests.CancelCLIUpdate()) { self.updateHome($0) }
  }
  func cancelConnection() {
    submit(NativeRequests.CancelConnection()) { self.updateHome($0) }
  }
  func setAccountCredits(_ provider: String, account: String, _ allowed: Bool) {
    submit(NativeRequests.SetAccountCredits(provider: provider, account: account, allowed: allowed)) { self.updateHome($0) }
  }
  // A saved crew, the Lead alone, or the Lead with chosen roles; nil uses the
  // selected saved team. The host prepares the workspace in the background.
  func createTask(
    crew: CrewSelection? = nil, done: @escaping @MainActor @Sendable () -> Void
  ) {
    guard creation?.active != true else { return }
    let request = newRequest + attachmentText(newAttachments)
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
    newAttachments = []
    attachmentDraftID = UUID()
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
    guard creationReadyAt <= .now else {
      if creationRetry == nil { scheduleCreationPoll(at: creationReadyAt) }
      return
    }
    creationPolling = true
    creationRetry?.cancel()
    creationRetry = nil
    native.call(NativeRequests.PollTaskCreation(operation_id: creation.operation_id)) {
      [weak self] result in
      guard let self else { return }
      self.creationPolling = false
      switch result {
      case .success(let value):
        self.creationRetryDelay = 1
        self.applyCreation(value)
      case .failure(let failure):
        self.failed(failure)
        self.creationReadyAt = .now + .seconds(self.creationRetryDelay)
        self.scheduleCreationPoll()
        self.creationRetryDelay = min(self.creationRetryDelay * 2, 30)
      }
    }
  }
  private func scheduleCreationPoll(at deadline: ContinuousClock.Instant? = nil) {
    creationRetry?.cancel()
    guard creation?.active == true && !closing else { creationRetry = nil; return }
    let deadline = deadline ?? .now + .seconds(creationRetryDelay)
    creationRetry = Task { [weak self] in
      do { try await ContinuousClock().sleep(until: deadline) } catch { return }
      guard !Task.isCancelled else { return }
      self?.creationRetry = nil
      self?.pollCreation()
    }
  }
  private func applyCreation(_ value: TaskCreation) {
    guard creation == nil || creation?.operation_id == value.operation_id else { return }
    creationRetry?.cancel()
    creationRetry = nil
    creationReadyAt = .now
    creationRetryDelay = 1
    switch value.state {
    case "ready":
      guard let result = value.result, let pending = creationDone else { creation = nil; return }
      creationDone = nil
      if let start = result.git_start, start.source == "local_fallback" {
        startNotices[result.task_id] =
          "Couldn't fetch \(start.base_branch) from the remote, so this started from the local \(start.base_branch)."
      }
      adoptCreated(result, request: pending.request, done: pending.done)
      // Cleared once the task screen has taken over, so the new task question
      // and its large mark do not come back for a frame.
      creation = nil
    case "cancelled":
      creation = nil
      creationDone = nil
    default:
      creation = value
      // Change notifications drive polling; this only covers a missed one.
      if value.active { scheduleCreationPoll() }
    }
  }
  private func adoptCreated(
    _ value: CreatedTaskReply, request: String, done: @escaping @MainActor @Sendable () -> Void
  ) {
    rememberDrafts()
    generation += 1
    historyLoading = false
    selected = value.task_id
    draft = ""
    thread = ThreadStore()
    workspace = nil
    changes = nil
    changesError = nil
    changesKey = nil
    files = nil
    filesError = nil
    filesKey = nil
    previews = [:]
    executionMembers = [:]
    taskCrew = nil
    executionLoaded = nil
    applyView(value.view)
    updateHome(value.home)
    if let failure = value.run_error {
      error = "Saved the task but couldn't run it: " + failure
    }
    if newRequest + attachmentText(newAttachments) == request {
      newRequest = ""
      previousDraft = nil
      newAttachments = []
      attachmentDraftID = UUID()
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
    formError: (@MainActor @Sendable (String) -> Void)? = nil,
    done: @escaping @MainActor @Sendable (RoleRevision) -> Void
  ) {
    submit(NativeRequests.CreateRole(definition: definition), formError: formError) { role in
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
  func updateRole(
    _ role: RoleRevision, _ definition: RoleDefinition,
    formError: (@MainActor @Sendable (String) -> Void)? = nil,
    done: @escaping @MainActor @Sendable () -> Void = {}
  ) {
    submit(NativeRequests.UpdateRole(expected: role.reference, definition: definition), formError: formError) { saved in
      self.receiveRoles([saved])
      self.crewEdited()
      done()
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
  func createCrew(
    name: String, bindings: [RoleBinding], done: @escaping @MainActor @Sendable (ExecutionSnapshot) -> Void = { _ in }
  ) {
    submit(NativeRequests.CreateRoleTeam(name: name, bindings: bindings)) {
      self.crewEdited()
      done($0)
    }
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
  // MARK: Recommendations

  // Missing with an older host; every recommendation surface hides then.
  var recommendations: RoleRecommendations? { home?.recommendations }
  // Matched by role name, as the core does; renamed roles and Computer Use get none.
  func recommendation(for name: String) -> RoleRecommendation? {
    recommendations?.roles.first { $0.name == name && !$0.candidates.isEmpty }
  }
  func recommendedPick(for name: String) -> RoleRecommendationCandidate? {
    guard let role = recommendation(for: name), let index = role.selected, role.candidates.indices.contains(index)
    else { return nil }
    let pick = role.candidates[index]
    return pick.model != nil && pick.effort != nil ? pick : nil
  }

  struct RecommendationUndo {
    struct Entry {
      let expected: RoleReference
      let definition: RoleDefinition
    }
    let entries: [Entry]
  }
  private(set) var recommendationUndo: RecommendationUndo?

  private var recommendationRoles: [RoleRevision] {
    (crews?.crews ?? []).compactMap { if case .role(let role) = $0 { role } else { nil } }
  }

  private func receiveRoles(_ roles: [RoleRevision]) {
    guard let current = crews else { return }
    crews = CrewsReply(
      crews: current.crews.map { crew in
        guard case .role(let old) = crew, let saved = roles.first(where: { $0.id == old.id }) else { return crew }
        return .role(saved)
      }, models: current.models, default_team: current.default_team)
  }

  var canUndoRecommendations: Bool {
    guard let undo = recommendationUndo, !undo.entries.isEmpty else { return false }
    return undo.entries.allSatisfy { entry in
      recommendationRoles.contains { $0.reference == entry.expected }
    }
  }
  // One role's apply can be undone while it keeps the revision apply returned.
  func canUndoRecommendation(role: Int64) -> Bool {
    guard let entry = recommendationUndo?.entries.first(where: { $0.expected.id == role }) else { return false }
    return recommendationRoles.contains { $0.reference == entry.expected }
  }

  func addRecommendedRole(_ key: String) {
    submit(NativeRequests.AddRecommendedRole(role: key)) { _ in self.crewEdited() }
  }
  func applyRecommendations(roles: [Int64]) {
    let before = recommendationRoles.filter { roles.contains($0.id) }
    guard before.count == roles.count else { return }
    submit(NativeRequests.ApplyRoleRecommendations(roles: roles)) { reply in
      let entries = reply.roles.compactMap { role -> RecommendationUndo.Entry? in
        guard let previous = before.first(where: { $0.id == role.id }),
              previous.definition != role.definition else { return nil }
        return RecommendationUndo.Entry(expected: role.reference, definition: previous.definition)
      }
      // Applying role by role adds up, so one undo still restores them all.
      let kept = (self.recommendationUndo?.entries ?? []).filter { old in !entries.contains { $0.expected.id == old.expected.id } }
      let all = kept + entries
      self.recommendationUndo = all.isEmpty ? nil : RecommendationUndo(entries: all)
      self.receiveRoles(reply.roles)
      self.crewEdited()
    }
  }
  // Keep un-restored entries if a request fails. Every role uses the revision
  // returned by apply, so undo cannot overwrite a later role edit.
  func undoRecommendations(roles: [Int64]? = nil) {
    guard !busy && !closing,
      let entry = recommendationUndo?.entries.first(where: { roles?.contains($0.expected.id) ?? true })
    else { return }
    submit(
      NativeRequests.UpdateRole(expected: entry.expected, definition: entry.definition),
      onFailure: { self.crewEdited() }
    ) { saved in
      self.receiveRoles([saved])
      let remaining = (self.recommendationUndo?.entries ?? []).filter { $0.expected.id != entry.expected.id }
      self.recommendationUndo = remaining.isEmpty ? nil : RecommendationUndo(entries: remaining)
      if remaining.contains(where: { roles?.contains($0.expected.id) ?? true }) {
        self.undoRecommendations(roles: roles)
      } else {
        self.crewEdited()
      }
    }
  }

  // Saved crews and roles for the new-task picker; read when the picker opens.
  private(set) var crews: CrewsReply?
  // A chosen crew's latest known revision: the crew list reloads after every edit.
  func crewReference(_ id: Int64) -> ExecutionReference? {
    crews?.crews.lazy.compactMap { if case .team(let team) = $0, team.reference.id == id { team.reference } else { nil } }.first
      ?? teams.first { $0.reference.id == id }?.reference
      ?? (home?.default_team.id == id ? home?.default_team : nil)
  }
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
      NativeRequests.Reference(task_id: selected, session: control.session, reference: reference), taskScoped: true
    ) {
      self.detailTitle = "Saved run evidence"
      self.detail = $0
      self.detailChanges = nil
      self.showDetail = true
    }
  }
  // The panel already holds the task's changes; asking again could be dropped
  // while another request runs, leaving the button without an answer.
  func diff() {
    if let changes {
      detailTitle = "Task changes"
      detail = ""
      detailChanges = changes
      showDetail = true
      return
    }
    guard canAct, let selected, let control else { return }
    submit(NativeRequests.Diff(task_id: selected, session: control.session), taskScoped: true) {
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
    return "\(Product.name) data, including Trash. Checked every 5 minutes.\n" + measured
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
  func internalProjectName(_ path: String) -> String {
    if path.contains("/chats/") { return "Tasks" }
    return projectName(path)
  }
  func refreshPlan() {
    guard let selected else { return }
    native.call(NativeRequests.TaskPlan(task_id: selected)) { [weak self] result in
      guard self?.selected == selected else { return }
      if case .success(let plan) = result { self?.taskPlan = plan }
    }
  }
  func renameTask(_ id: Int64, title: String) {
    submit(NativeRequests.RenameTask(task_id: id, title: title)) { self.updateHome($0) }
  }
  func archiveTask(_ id: Int64, archived: Bool = true) {
    submit(NativeRequests.ArchiveTask(task_id: id, archived: archived)) {
      self.updateHome($0)
      self.reloadOlderTasks()
      self.refreshArchive()
    }
  }
  func refreshArchive() {
    native.call(NativeRequests.Archive()) { [weak self] result in
      if case .success(let value) = result { self?.archive = value }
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
          self.draft = ""
        }
        self.drafts.removeValue(forKey: id)
        self.roleQuestionDrafts.removeValue(forKey: id)
        self.elicitationDrafts.removeValue(forKey: id)
        self.messageReceipts.removeValue(forKey: id)
        self.updateHome(value)
        self.reloadOlderTasks()
        self.refreshTrash()
      case .failure(let failure): self.failed(failure)
      }
      self.finishedRequest()
    }
  }
  // nil empties Trash.
  func deleteTrashed(_ id: Int64? = nil) {
    submit(NativeRequests.DeleteTrashed(task_id: id)) { self.trash = $0 }
  }
  func restoreTask(_ id: Int64) {
    submit(NativeRequests.RestoreTask(task_id: id)) {
      self.updateHome($0)
      self.reloadOlderTasks()
      self.refreshTrash()
    }
  }
  // Earlier history joins the top of the thread as the user scrolls up to it.
  // A read, so it runs beside other requests instead of waiting for them.
  func earlier(count: Int = 40) {
    guard opened && !closing && thread.opened && !historyLoading && thread.hasEarlier,
      let selected, let before = thread.firstOrdinal else { return }
    historyLoading = true
    let epoch = generation
    native.call(NativeRequests.ThreadEarlier(task_id: selected, before_ordinal: before, count: count)) {
      [weak self] result in
      guard let self, self.generation == epoch else { return }
      self.historyLoading = false
      guard !self.closing else { return }
      switch result {
      case .success(let page): self.thread.apply(page, as: .earlier)
      case .failure(let failure): self.failed(failure)
      }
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
  func checkShutdown(completion: @escaping @MainActor @Sendable (Result<ShutdownStatus, NativeFailure>) -> Void) {
    // Let an admitted UI mutation finish its response and any chained saves
    // before freezing admission. Cancelling Quit must not lose their callbacks.
    if busy {
      quitWait = Task { [weak self] in
        while self?.busy == true {
          do { try await Task.sleep(for: .milliseconds(100)) } catch { return }
        }
        guard let self, !Task.isCancelled else { return }
        self.quitWait = nil
        self.checkShutdown(completion: completion)
      }
      return
    }
    // Freeze UI admission before queuing the authoritative read. Otherwise a
    // new Run could be queued behind an empty snapshot but ahead of shutdown.
    closing = true
    refreshTimer?.cancel()
    refreshTimer = nil
    refreshDeadline = nil
    native.call(NativeRequests.CheckShutdown()) { [weak self] result in
      if case .failure(let failure) = result {
        self?.error = failure.message
        self?.cancelShutdownCheck()
      }
      completion(result)
    }
  }
  func cancelShutdownCheck() {
    closing = false
    startObserving()
  }
  func shutdown(completion: @escaping @MainActor @Sendable (Bool) -> Void) {
    cliCheckTimer?.cancel()
    cliCheckTimer = nil
    closing = true
    quitWait?.cancel()
    quitWait = nil
    creationRetry?.cancel()
    creationRetry = nil
    connected = false
    generation += 1
    native.setChangeHandler(nil)
    observing = false
    refreshTimer?.cancel()
    refreshTimer = nil
    refreshDeadline = nil
    taskRefresh.needed = false
    homeRefresh.needed = false
    storageRefresh.needed = false
    changesRefresh.needed = false
    filesRefresh.needed = false
    executionRefresh.needed = false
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
// A crew is kept by id, so editing its roles keeps it chosen; sending uses its
// current revision.
enum CrewChoice: Equatable {
  case team(Int64)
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

// Metadata from the latest host response, shared by model menus and usage marks.
enum ProviderDirectory {
  static var connections: [ProviderConnectionInfo] = []
  static func info(_ id: String) -> ProviderConnectionInfo? {
    connections.first { $0.provider == id || $0.usage_provider == id }
  }
  static func usage(_ id: String) -> String { info(id)?.usage_provider ?? id }
  static func name(_ id: String) -> String { info(id)?.display_name ?? id }
  static func modelOrder(_ id: String) -> Int { info(id)?.model_menu_order ?? Int.max }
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
    return seen.count > 1 || (home?.clients ?? []).filter { ProviderDirectory.usage($0.provider) == identity.provider && $0.account != nil }.count > 1 ? label : nil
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

private struct RefreshRead {
  var needed = false
  var inFlight = false
  var readyAt = ContinuousClock.now
  private var delay: Double = 0.5
  var ready: Bool { needed && !inFlight && readyAt <= .now }
  mutating func begin() { needed = false; inFlight = true }
  mutating func resetRetry() { delay = 0.5; readyAt = .now }
  mutating func finish(success: Bool) {
    inFlight = false
    if success { resetRetry() } else {
      needed = true
      readyAt = .now + .seconds(delay)
      delay = min(delay * 2, 30)
    }
  }
}
private extension Result {
  var isSuccess: Bool { if case .success = self { return true }; return false }
}

// What the Files tab shows for one file.
enum FilePreview: Equatable {
  case loading(path: [UInt8], name: String)
  case loaded(WorkspaceFileContent)
  case failed(path: [UInt8], name: String, message: String)
  var path: [UInt8] {
    switch self {
    case .loading(let path, _), .failed(let path, _, _): return path
    case .loaded(let content): return content.path
    }
  }
  var name: String {
    switch self {
    case .loading(_, let name), .failed(_, let name, _): return name
    case .loaded(let content): return content.display_path
    }
  }
}
