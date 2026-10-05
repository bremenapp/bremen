import AppKit
import SwiftUI

@MainActor
final class AppModel: ObservableObject {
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
  private var timer: Timer?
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
        self.startTimer()
      case .failure(let failure): self.error = failure.message
      }
    }
  }

  func shown() {
    visible = true
    if opened {
      refreshHome()
      if busy { reattachRequested = true } else if let selected { openTask(selected) }
      startTimer()
    }
  }
  func detached() {
    visible = false
    generation += 1
    connected = false
    if let selected { drafts[selected] = draft }
    timer?.invalidate()
    timer = nil
    native.call(.object(["op": .string("detach")])) { _ in }
  }
  private func finishedRequest() {
    busy = false
    if reattachRequested && visible && !closing {
      reattachRequested = false
      refreshHome()
      if let selected { openTask(selected) }
    }
  }
  private func startTimer() {
    guard visible && timer == nil && !closing else { return }
    timer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in
      Task { @MainActor in self?.poll() }
    }
    timer?.tolerance = 0.25
  }
  private func updateHome(_ value: JSON) {
    home = value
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
    control = value["control"]
    connected = true
    let page = value["timeline"]
    guard page != .null else { return }
    cursor = page["cursor"]
    if page["omitted_through"] != .null || page["prior_history_unavailable"].flag {
      historyNotice = "보관 범위를 벗어난 일부 진행 기록은 표시되지 않습니다."
    }
    if page["capture_unfinished"].flag { historyNotice = "이전 실행의 마지막 진행 기록이 일부 저장되지 않았을 수 있습니다." }
    timeline.apply(page)
    events = timeline.rows
    if timeline.omitted { historyNotice = "화면에는 최근 진행 기록을 최대 200개 표시합니다. 생략·잘림 표시는 해당 기록에서 확인하세요." }
    if page["has_more"].flag { poll() }
  }
  func poll() {
    guard visible && opened && !closing && !busy && !polling, let selected, control != .null else {
      return
    }
    polling = true
    let epoch = generation
    native.call(
      .object([
        "op": .string("poll"), "task_id": .integer(selected), "session": control["session"],
        "cursor": cursor,
      ])
    ) { [weak self] result in
      guard let self else { return }
      self.polling = false
      guard self.generation == epoch && self.visible && !self.closing else { return }
      switch result {
      case .success(let value): self.applyView(value)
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
    timer?.invalidate()
    timer = nil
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
