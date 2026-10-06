import AppKit
import SwiftUI

@MainActor
final class AppModel: ObservableObject {
  @Published var trash: JSON = .null
  @Published var storage: JSON = .null
  @Published var browsingHistory = false
  @Published var historyHasMore = false
  @Published var historyHasPrevious = true
  @Published var firstSequence: Int64 = 0
  @Published var lastSequence: Int64 = 0
  private var refreshNeeded = false
  private var refreshScheduled = false
  @Published var home: JSON = .null
  @Published var control: JSON = .null
  @Published var selected: Int64?
  @Published var events: [EventRow] = []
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
  @Published var project = ""
  @Published var newRequest = ""
  @Published var selectedTeam: Int64 = 0
  @Published var workspaceMode = ""
  @Published var base = "HEAD"
  private let native: any NativeCalling
  init(native: any NativeCalling = NativeClient()) { self.native = native }
  private var cursor: JSON = .null
  private var timeline = TimelineModel()
  private var generation = 0
  private var visible = false
  private var polling = false
  private var reattachRequested = false
  private var drafts: [Int64: String] = [:]
  private var messageReceipt: (task: Int64, text: String, reply: JSON, id: String)?

  var taskRows: [JSON] { home["tasks"].items }
  var teams: [JSON] { home["teams"].items }
  var catalog: [JSON] { home["catalog"].items }
  var canAct: Bool { connected && !busy && !closing }

  func open() {
    let root: URL
    if let value = ProcessInfo.processInfo.environment["SITTA_APP_DATA"] {
      root = URL(fileURLWithPath: value, isDirectory: true)
    } else {
      root = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        .appendingPathComponent("Sitta", isDirectory: true)
    }
    busy = true
    native.call(.object(["op": .string("open"), "directory": .string(root.path)])) {
      [weak self] result in
      guard let self else { return }
      self.finishedRequest()
      switch result {
      case .success(let home):
        self.opened = true
        self.updateHome(home)
        self.startObserving()
      case .failure(let failure): self.error = failure.message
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
    native.call(.object(["op": .string("detach")])) { _ in }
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
  private func updateHome(_ value: JSON) {
    home = value
    storage = value["storage"]
    if selectedTeam == 0 { selectedTeam = value["default_team"]["id"].int }
    if project.isEmpty { project = value["projects"].items.first?.text ?? "" }
  }
  func refreshHome(before: Int64? = nil) {
    guard opened && !closing else { return }
    native.call(.object(["op": .string("home"), "before": before.map(JSON.integer) ?? .null])) {
      [weak self] result in
      guard let self else { return }
      if case .success(let value) = result {
        self.updateHome(value)
      } else if case .failure(let e) = result {
        self.error = e.message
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
    control = .null
    cursor = .null
    events = []
    timeline = TimelineModel()
    historyNotice = ""
    native.call(
      .object(["op": .string(prepare ? "prepare_task" : "open_task"), "task_id": .integer(id)])
    ) { [weak self] result in
      guard let self else { return }
      self.finishedRequest()
      guard self.generation == epoch && self.visible else { return }
      switch result {
      case .success(let value): self.applyView(value)
      case .failure(let failure): self.error = failure.message
      }
    }
  }
  private func applyView(_ value: JSON) {
    if value["storage"] != .null && storage != value["storage"] { storage = value["storage"] }
    if control != value["control"] { control = value["control"] }
    connected = true
    let page = value["timeline"]
    guard page != .null && !browsingHistory else { return }
    cursor = page["cursor"]
    if firstSequence == 0 { firstSequence = page["entries"].items.first?["seq"].int ?? 0 }
    lastSequence = page["entries"].items.last?["seq"].int ?? lastSequence
    if page["omitted_through"] != .null || page["prior_history_unavailable"].flag {
      historyNotice = "이전 버전에서 저장하지 않은 진행 기록이 있습니다."
    }
    if page["capture_unfinished"].flag { historyNotice = "이전 실행의 마지막 진행 기록이 일부 저장되지 않았을 수 있습니다." }
    timeline.apply(page)
    if events != timeline.rows { events = timeline.rows }
    if timeline.omitted {
      firstSequence = timeline.rows.first?.lastSequence ?? firstSequence
      historyNotice = "화면에는 최근 기록을 최대 200개 표시합니다. 이전 기록 버튼으로 저장된 기록을 읽을 수 있습니다."
    }
    if page["has_more"].flag { requestRefresh() }
  }
  func poll() {
    guard visible && opened && !closing && !busy && !polling else {
      return
    }
    polling = true
    refreshNeeded = false
    let epoch = generation
    let viewingTask = selected != nil && control != .null
    let request: JSON =
      viewingTask
      ? .object([
        "op": .string("poll"), "task_id": .integer(selected!), "session": control["session"],
        "cursor": cursor, "state_only": .bool(browsingHistory),
      ]) : .object(["op": .string("storage")])
    native.call(
      request
    ) { [weak self] result in
      guard let self else { return }
      self.polling = false
      defer { self.scheduleRefresh() }
      guard self.generation == epoch && self.visible && !self.closing else { return }
      switch result {
      case .success(let value):
        if viewingTask { self.applyView(value) } else { self.storage = value }
      case .failure(let failure):
        self.connected = false
        self.error = failure.message
      }
    }
  }
  func action(_ name: String, accept: Bool? = nil) {
    guard canAct, let selected else { return }
    var action: [String: JSON] = [
      "action": .string(name), "session": control["session"], "revision": control["revision"],
    ]
    if name == "run" || name == "recover" {
      action["workflow_revision"] = control["workflow_revision"]
    }
    if name == "recover" { action["owner"] = control["recovery"] }
    if let accept {
      action["request_id"] = control["pending"]["id"]
      action["accept"] = .bool(accept)
    }
    submit(
      .object(["op": .string("action"), "task_id": .integer(selected), "action": .object(action)])
    ) {
      self.control = $0["control"]
      self.poll()
      self.refreshHome()
    }
  }
  func sendMessage() {
    guard canAct, let selected, !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    else { return }
    let text = draft
    let reply = control["question"] == .null ? JSON.null : control["workflow_revision"]
    if messageReceipt?.task != selected || messageReceipt?.text != text
      || messageReceipt?.reply != reply
    {
      messageReceipt = (selected, text, reply, UUID().uuidString)
    }
    guard let receipt = messageReceipt else { return }
    busy = true
    let epoch = generation
    native.call(
      .object([
        "op": .string("action"), "task_id": .integer(selected),
        "action": .object([
          "action": .string("message"), "session": control["session"],
          "message_id": .string(receipt.id), "text": .string(text), "reply_to": reply,
        ]),
      ])
    ) { [weak self] result in
      guard let self else { return }
      self.finishedRequest()
      switch result {
      case .success(let value):
        self.messageReceipt = nil
        if self.drafts[selected] == text { self.drafts[selected] = "" }
        if self.selected == selected && self.draft == text { self.draft = "" }
        if self.generation == epoch && self.visible {
          self.control = value["control"]
          self.poll()
          self.refreshHome()
        }
      case .failure(let failure): self.error = failure.message
      }
    }
  }
  private func submit(_ request: JSON, success: @escaping @MainActor (JSON) -> Void) {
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
      case .failure(let failure): self.error = failure.message
      }
    }
  }
  func connect(provider: String, executable: String, percent: Double) {
    submit(
      .object([
        "op": .string("connect"),
        "client": .object(["provider": .string(provider), "executable": .string(executable)]),
        "workspace": .string(project), "max_percent": .number(percent),
      ])
    ) { value in
      self.updateHome(value["home"])
      self.connected = false
      if let selected = self.selected { self.openTask(selected) }
    }
  }
  func configureTeam(_ team: JSON, model: JSON, effort: JSON) {
    submit(
      .object([
        "op": .string("configure_team"), "expected": team["reference"], "model": model,
        "effort": effort,
      ])
    ) { self.updateHome($0) }
  }
  func copyTeam(_ team: JSON, name: String) {
    submit(
      .object(["op": .string("copy_team"), "source": team["reference"], "name": .string(name)])
    ) { self.updateHome($0) }
  }
  func defaultTeam(_ id: Int64) {
    submit(.object(["op": .string("default_team"), "id": .integer(id)])) {
      self.selectedTeam = id
      self.updateHome($0)
    }
  }
  func createTask(done: @escaping () -> Void) {
    guard let team = teams.first(where: { $0["reference"]["id"].int == selectedTeam }) else {
      return
    }
    let request = newRequest
    submit(
      .object([
        "op": .string("create_task"), "project": .string(project), "mode": .string(workspaceMode),
        "base": .string(base),
        "team": team["reference"], "request": .string(request),
      ])
    ) { value in
      if let selected = self.selected { self.drafts[selected] = self.draft }
      self.generation += 1
      self.browsingHistory = false
      self.historyHasPrevious = true
      self.firstSequence = 0
      self.lastSequence = 0
      self.selected = value["task_id"].int
      self.draft = ""
      self.events = []
      self.timeline = TimelineModel()
      self.cursor = .null
      self.historyNotice = ""
      self.applyView(value["view"])
      self.updateHome(value["home"])
      if self.newRequest == request {
        self.newRequest = ""
        done()
      }
    }
  }
  func inspect(_ reference: JSON) {
    guard canAct, let selected else { return }
    submit(
      .object([
        "op": .string("reference"), "task_id": .integer(selected), "session": control["session"],
        "reference": reference,
      ])
    ) {
      self.detailTitle = "저장된 실행 근거"
      self.detail = $0.pretty
      self.showDetail = true
    }
  }
  func diff() {
    guard canAct, let selected else { return }
    submit(
      .object(["op": .string("diff"), "task_id": .integer(selected), "session": control["session"]])
    ) {
      self.detailTitle = "작업 변경"
      self.detail = $0.pretty
      self.showDetail = true
    }
  }
  var storageLabel: String {
    guard storage["bytes"] != .null else { return "저장 공간 확인 중…" }
    return "저장 공간 "
      + ByteCountFormatter.string(fromByteCount: storage["bytes"].int, countStyle: .file)
  }
  var storageHelp: String {
    let date = Date(timeIntervalSince1970: Double(storage["measured_ms"].int) / 1000)
    let measured =
      storage["measured_ms"] == .null ? "아직 측정하지 않았습니다." : "마지막 측정: " + date.formatted()
    return "휴지통을 포함한 Sitta 데이터입니다. 5분마다 확인합니다.\n" + measured
      + (storage["error"].text.isEmpty ? "" : "\n" + storage["error"].text)
  }
  func refreshTrash(before: Int64? = nil) {
    guard opened && !closing else { return }
    native.call(.object(["op": .string("trash"), "before": before.map(JSON.integer) ?? .null])) {
      [weak self] result in
      switch result {
      case .success(let value): self?.trash = value
      case .failure(let failure): self?.error = failure.message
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
    native.call(.object(["op": .string("trash_task"), "task_id": .integer(id)])) {
      [weak self] result in
      guard let self else { return }
      switch result {
      case .success(let value):
        if self.selected == id {
          self.generation += 1
          self.selected = nil
          self.control = .null
          self.connected = false
          self.events = []
          self.draft = ""
        }
        self.drafts.removeValue(forKey: id)
        self.updateHome(value)
        self.refreshTrash()
      case .failure(let failure): self.error = failure.message
      }
      self.finishedRequest()
    }
  }
  func restoreTask(_ id: Int64) {
    submit(.object(["op": .string("restore_task"), "task_id": .integer(id)])) {
      self.updateHome($0)
      self.refreshTrash()
    }
  }
  func history(before: Int64) {
    guard canAct, let selected else { return }
    submit(
      .object([
        "op": .string("history"), "task_id": .integer(selected), "session": control["session"],
        "before": .integer(before),
      ])
    ) { page in
      guard !page["entries"].items.isEmpty else {
        self.historyHasPrevious = false
        self.historyNotice = "더 이전에 저장된 기록이 없습니다."
        return
      }
      self.browsingHistory = true
      self.timeline = TimelineModel()
      self.timeline.apply(page, combineStreams: false)
      self.historyHasMore = page["has_more"].flag
      self.events = self.timeline.rows
      self.firstSequence = page["entries"].items.first?["seq"].int ?? 0
      self.lastSequence = page["entries"].items.last?["seq"].int ?? 0
      self.historyHasPrevious = self.firstSequence > max(1, page["omitted_through"].int + 1)
      self.historyNotice =
        page["omitted_through"] != .null ? "이전 버전에서 저장하지 않은 기록이 있습니다." : "저장된 이전 기록을 보고 있습니다."
    }
  }
  func pickFolder() {
    let panel = NSOpenPanel()
    panel.canChooseDirectories = true
    panel.canChooseFiles = false
    panel.canCreateDirectories = false
    panel.prompt = "프로젝트 선택"
    if panel.runModal() == .OK { project = panel.url?.path ?? "" }
  }
  func shutdown(completion: @escaping (Bool) -> Void) {
    closing = true
    connected = false
    generation += 1
    native.setChangeHandler(nil)
    refreshNeeded = false
    native.call(.object(["op": .string("shutdown")])) { [weak self] result in
      switch result {
      case .success: completion(true)
      case .failure(let failure):
        self?.error = failure.message
        completion(false)
      }
    }
  }
}
