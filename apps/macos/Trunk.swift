import Foundation

// Maps the saved timeline onto the center panel: the Lead is the trunk, every
// other role is a branch that leaves the trunk and returns to it. Pure data, so
// the mapping is tested without SwiftUI. Values the host leaves nil stay unknown
// here; nothing is parsed from text or invented.

struct TrunkInput {
  var task: TimelineTask?
  var rows: [EventRow] = []
  var chapters: [Int64: AttemptChapter] = [:]
  var checks: [Int64: TimelineCheck] = [:]
  var messages: [Int64: MessageDelivery] = [:]
  var chapterIndex: ChapterIndex?
  // Member ID of the task's Lead from its execution snapshot. Without it no
  // attempt is treated as the Lead; role names are user-editable and not used.
  var leadRole: String?
  var historyGap = false
  var running = false
  var question: String?
}

struct CommandRecord: Equatable, Identifiable {
  let id: String
  let command: String?
  let directory: String?
  let reference: TimelineReference?
  var running = false
  var failed = false
}

// What a stretch of tools did. Files are counted once each, by path; a read or
// edit with no reported path counts as its own file.
struct ToolTally: Equatable {
  var records: [CommandRecord] = []
  var read: Set<String> = []
  var searches = 0
  var modified: Set<String> = []
  var commands = 0
  var failed = 0
  var declined = 0
  var isEmpty: Bool {
    read.isEmpty && modified.isEmpty && searches + commands + failed + declined == 0 && records.isEmpty
  }

  mutating func add(_ other: ToolTally) {
    records += other.records
    read.formUnion(other.read)
    searches += other.searches
    modified.formUnion(other.modified)
    commands += other.commands
    failed += other.failed
    declined += other.declined
  }

  enum Tone: Equatable { case plain, failed, declined }
  // What the tools did in words, the count standing out: "Explored 2 files", "Ran 1 command".
  // Reads and searches are exploring; edits and commands are what changed something.
  struct Phrase: Equatable {
    var verb = ""
    let count: Int
    let noun: String
    var tone = Tone.plain
    var text: String { (verb.isEmpty ? "" : verb + " ") + "\(count) \(noun)" }
  }
  var phrases: [Phrase] {
    var out: [Phrase] = []
    if !read.isEmpty { out.append(Phrase(verb: "Explored", count: read.count, noun: Self.noun(read.count, "file"))) }
    if searches > 0 {
      out.append(Phrase(verb: read.isEmpty ? "Explored" : "", count: searches, noun: Self.noun(searches, "search", "searches")))
    }
    if !modified.isEmpty { out.append(Phrase(verb: "Edited", count: modified.count, noun: Self.noun(modified.count, "file"))) }
    if commands > 0 { out.append(Phrase(verb: "Ran", count: commands, noun: Self.noun(commands, "command"))) }
    if failed > 0 { out.append(Phrase(count: failed, noun: "failed", tone: .failed)) }
    if declined > 0 { out.append(Phrase(count: declined, noun: "denied", tone: .declined)) }
    return out
  }
  static func noun(_ n: Int, _ one: String, _ many: String? = nil) -> String { n == 1 ? one : many ?? one + "s" }
  static func count(_ n: Int, _ noun: String) -> String { "\(n) \(noun)\(n == 1 ? "" : "s")" }
}

struct FileTouch: Equatable {
  let path: String
  // Nil when the provider reports no verified line counts for this file.
  var additions: UInt64?
  var deletions: UInt64?
  var name: String { (path as NSString).lastPathComponent }
}

// The model that wrote a piece of Lead prose, named only when a conversation
// model may have written the user-facing text.
struct ProseAuthor: Equatable {
  let model: String
  let provider: String
}

enum TrunkBlock: Equatable, Identifiable {
  case prose(id: String, text: String, streaming: Bool, interrupted: Bool, author: ProseAuthor? = nil)
  // Seconds stay nil when the provider gave no observed start and end.
  case thinking(id: String, seconds: Int?, text: String, streaming: Bool)
  case tools(id: String, tally: ToolTally)
  case modelChange(id: String, text: String)
  // Sitta's own step between turns, such as an accepted decision.
  case status(id: String, text: String)
  // Command output, folded by default.
  case output(id: String, text: String, streaming: Bool)
  case error(id: String, text: String)
  case files(id: String, files: [FileTouch])
  case check(TimelineCheck)
  case roleCall(id: String, role: String, instructions: String)
  // A stretch of thinking, commands and output with no prose between, as one line.
  indirect case work(id: String, steps: [TrunkBlock])

  var id: String {
    switch self {
    case .prose(let id, _, _, _, _), .thinking(let id, _, _, _), .tools(let id, _),
      .modelChange(let id, _), .status(let id, _), .output(let id, _, _), .error(let id, _),
      .files(let id, _), .roleCall(let id, _, _), .work(let id, _):
      id
    case .check(let check): "check-\(check.command_id)"
    }
  }
}

extension [TrunkBlock] {
  // Every block with work stretches opened up, in order.
  var steps: [TrunkBlock] {
    flatMap { block -> [TrunkBlock] in
      if case .work(_, let steps) = block { return steps }
      return [block]
    }
  }
  // Two or more steps in a row with no prose between fold into one work line;
  // a single step stays as it is.
  var grouped: [TrunkBlock] {
    var out: [TrunkBlock] = []
    var run: [TrunkBlock] = []
    func close() {
      if run.count > 1 { out.append(.work(id: "work-\(run[0].id)", steps: run)) } else { out += run }
      run = []
    }
    for block in steps {
      switch block {
      case .thinking, .tools, .output: run.append(block)
      default:
        close()
        out.append(block)
      }
    }
    close()
    return out
  }
}

struct TrunkBranch: Equatable {
  enum State: Equatable { case now, done }
  let attemptID: Int64
  let title: String
  let role: String
  let symbol: RoleSymbol
  let model: String
  let provider: String
  let state: State
  let startedMs: Int64?
  let endedMs: Int64?
  let endReason: AttemptEndReason?
  let summary: String?
  // Earlier attempts of the same role on the same assigned scope.
  var redo = 0
  let blocks: [TrunkBlock]
  // What the running attempt is doing now, from its latest running tool.
  var liveLabel: String?
}

struct TrunkLead: Equatable {
  enum Kind: Equatable { case plan, check, final, conversation }
  let attemptID: Int64
  // The model this Lead attempt ran on.
  var model = ""
  var provider = ""
  let kind: Kind
  let startedMs: Int64?
  let endedMs: Int64?
  var segmentID = ""
  let blocks: [TrunkBlock]
  let live: Bool
  // What the running Lead is doing now, from its latest running tool.
  var liveLabel: String?
}

enum TrunkItem: Equatable, Identifiable {
  case gap(id: String, text: String)
  case user(id: String, text: String, delivery: String?)
  case lead(TrunkLead)
  case branch(TrunkBranch)
  case notice(id: String, text: String)
  // A failure outside any attempt, drawn as a red node on the trunk.
  case problem(id: String, text: String)
  case question(id: String, text: String, author: ProseAuthor? = nil)

  var isFinalLead: Bool {
    if case .lead(let lead) = self { return lead.kind == .final }
    return false
  }

  var id: String {
    switch self {
    case .gap(let id, _), .user(let id, _, _), .notice(let id, _), .problem(let id, _),
      .question(let id, _, _):
      id
    case .lead(let lead): "lead-\(lead.attemptID)-\(lead.segmentID)"
    case .branch(let branch): "branch-\(branch.attemptID)"
    }
  }
}

enum TrunkBuilder {
  static func items(_ input: TrunkInput) -> [TrunkItem] {
    var input = input
    if input.chapterIndex == nil {
      input.chapterIndex = ChapterIndex(input.chapters.values.map(ChapterSummary.init))
    }
    var items: [TrunkItem] = []
    if input.historyGap {
      items.append(.gap(id: "gap", text: "Some earlier history isn't shown"))
    }
    // Rows grouped into consecutive runs of one attempt, in journal order.
    var segments: [(attempt: Int64?, rows: [EventRow])] = []
    for row in input.rows {
      if let last = segments.last, last.attempt == row.attemptID, row.attemptID != nil {
        segments[segments.count - 1].rows.append(row)
      } else {
        segments.append((row.attemptID, [row]))
      }
    }
    var seen = Set<Int64>()
    let rootLeads = input.chapters.values.filter { isLead($0, input) }
    let lastLeadAttempt = rootLeads.max { $0.attempt_id < $1.attempt_id }?.attempt_id
    var finalRows: [Int64: String] = [:]
    for segment in segments {
      if let attempt = segment.attempt, let row = segment.rows.last { finalRows[attempt] = row.id }
    }
    for segment in segments {
      guard let attempt = segment.attempt, let chapter = input.chapters[attempt] else {
        items += segment.rows.compactMap { trunkLevel($0, input) }
        continue
      }
      if seen.contains(attempt) && !isLead(chapter, input) {
        // A later run of an attempt already shown (interleaved Sitta rows) joins it.
        merge(segment.rows, into: &items, attempt: attempt, input: input)
        continue
      }
      let firstSegment = seen.insert(attempt).inserted
      items.append(section(chapter, rows: segment.rows, input: input, lastLead: lastLeadAttempt,
        firstSegment: firstSegment, finalSegment: segment.rows.last?.id == finalRows[attempt]))
    }
    // The running attempt may not have produced a row yet.
    for chapter in input.chapters.values.sorted(by: { $0.started_ms < $1.started_ms })
    where !seen.contains(chapter.attempt_id) && chapter.ended_ms == nil {
      items.append(section(chapter, rows: [], input: input, lastLead: lastLeadAttempt))
    }
    if let question = input.question,
      !question.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    {
      let asked = input.rows.last { $0.kind == "waiting" && $0.text == question && $0.attemptID != nil }
      let author = hasConversation(input) ? asked.flatMap(author) : nil
      items.append(.question(id: "question", text: question, author: author))
    }
    return items
  }

  // A chapter owns all its runs, even when another role's rows interleave.
  // Lead runs remain separate slots in journal order; branches merge at their first slot.
  enum Unit: Hashable {
    case gap, row(String), chapter(Int64), question
  }
  struct Plan {
    var slots: [(Unit, Int)] = []
    var runs: [Int64: [[Int]]] = [:]
    var openingRows: [String: Int] = [:]
    var lastLead: Int64?
  }
  static func plan(_ input: TrunkInput) -> Plan {
    var plan = Plan()
    plan.lastLead = input.chapters.values.filter { isLead($0, input) }.map(\.attempt_id).max()
    if input.historyGap { plan.slots.append((.gap, 0)) }
    var previous: Int64?
    for (i, row) in input.rows.enumerated() {
      guard let id = row.attemptID, let chapter = input.chapters[id] else {
        plan.openingRows[row.id] = i
        plan.slots.append((.row(row.id), 0)); previous = nil; continue
      }
      if previous == id {
        let last = plan.runs[id]!.count - 1
        plan.runs[id]![last].append(i)
      } else {
        let offset = plan.runs[id, default: []].count
        plan.runs[id, default: []].append([i])
        if offset == 0 || isLead(chapter, input) { plan.slots.append((.chapter(id), offset)) }
      }
      previous = id
    }
    for chapter in input.chapters.values.sorted(by: { $0.started_ms < $1.started_ms })
    where plan.runs[chapter.attempt_id] == nil && chapter.ended_ms == nil {
      plan.runs[chapter.attempt_id] = [[]]
      plan.slots.append((.chapter(chapter.attempt_id), 0))
    }
    // Keep a slot even while there is no question, so it can change independently.
    plan.slots.append((.question, 0))
    return plan
  }
  static func items(_ unit: Unit, plan: Plan, input: TrunkInput) -> [TrunkItem] {
    switch unit {
    case .gap: return [.gap(id: "gap", text: "Some earlier history isn't shown")]
    case .row(let id):
      guard let index = plan.openingRows[id] else { return [] }
      return trunkLevel(input.rows[index], input).map { [$0] } ?? []
    case .question:
      guard let question = input.question, !question.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return [] }
      let asked = input.rows.last { $0.kind == "waiting" && $0.text == question && $0.attemptID != nil }
      return [.question(id: "question", text: question, author: hasConversation(input) ? asked.flatMap(author) : nil)]
    case .chapter(let id):
      guard let chapter = input.chapters[id], let runs = plan.runs[id] else { return [] }
      var out: [TrunkItem] = []
      for (index, run) in runs.enumerated() {
        let rows = run.map { input.rows[$0] }
        if index > 0 && !isLead(chapter, input) {
          merge(rows, into: &out, attempt: id, input: input)
        } else {
          out.append(section(chapter, rows: rows, input: input, lastLead: plan.lastLead,
            firstSegment: index == 0, finalSegment: index == runs.count - 1))
        }
      }
      return out
    }
  }

  static func isLead(_ chapter: AttemptChapter, _ input: TrunkInput) -> Bool {
    guard let lead = input.leadRole else { return false }
    return chapter.source.role == lead && chapter.parent_attempt == nil
  }

  private static func isConversation(_ chapter: AttemptChapter) -> Bool {
    chapter.source.function == "__lead_conversation"
  }

  // A task that used a conversation model names the writer of the Lead's final
  // and conversation prose, including the Lead's own text when writing failed.
  // Other prose sits under a header that already names its model.
  private static func hasConversation(_ input: TrunkInput) -> Bool {
    input.chapterIndex?.hasConversation == true
  }

  private static func author(_ row: EventRow) -> ProseAuthor? {
    guard let model = row.model, let provider = row.provider else { return nil }
    return ProseAuthor(model: model, provider: provider)
  }

  private static func attribute(_ blocks: [TrunkBlock], keep: Bool) -> [TrunkBlock] {
    guard !keep else { return blocks }
    return blocks.map { block in
      guard case .prose(let id, let text, let streaming, let interrupted, _) = block else { return block }
      return .prose(id: id, text: text, streaming: streaming, interrupted: interrupted)
    }
  }

  private static func keepsAuthor(_ kind: TrunkLead.Kind, _ input: TrunkInput) -> Bool {
    hasConversation(input) && (kind == .final || kind == .conversation)
  }

  private static func section(
    _ chapter: AttemptChapter, rows: [EventRow], input: TrunkInput, lastLead: Int64?,
    firstSegment: Bool = true, finalSegment: Bool = true
  ) -> TrunkItem {
    let checks = input.checks.values.filter { $0.after_attempt_id == chapter.attempt_id }
      .sorted { $0.started_ms < $1.started_ms }
    let live = chapter.ended_ms == nil && input.running
    if isLead(chapter, input) {
      // The latest response is also the pending question. Show it once in
      // the user-turn node below, while retaining the saved provider prose.
      let rows = rows.filter { row in
        !(chapter.attempt_id == lastLead && !live && matchesQuestion(row, input.question)
          && ["explanation", "answer", "response", "result"].contains(row.kind))
      }
      let firstLead = input.chapterIndex?.first[chapter.source.role]
      let kind: TrunkLead.Kind =
        isConversation(chapter) ? .conversation :
        chapter.end_reason == .completed && chapter.attempt_id == lastLead && finalSegment
        ? .final : chapter.attempt_id == firstLead && firstSegment ? .plan : .check
      return .lead(
        TrunkLead(
          attemptID: chapter.attempt_id, model: chapter.source.model, provider: chapter.source.provider,
          kind: kind, startedMs: chapter.started_ms,
          endedMs: chapter.ended_ms, segmentID: rows.first?.id ?? "pending",
          blocks: attribute(
            blocks(rows, checks: checks, ended: chapter.ended_ms != nil),
            keep: keepsAuthor(kind, input)),
          live: live, liveLabel: live ? liveLabel(rows) : nil))
    }
    return .branch(
      TrunkBranch(
        attemptID: chapter.attempt_id,
        title: chapter.instructions ?? chapter.role_name
          ?? chapter.source.role,
        role: chapter.role_name ?? chapter.source.role,
        symbol: chapter.role_symbol ?? .sparkles,
        model: chapter.source.model, provider: chapter.source.provider,
        state: live ? .now : .done,
        startedMs: chapter.started_ms, endedMs: chapter.ended_ms,
        endReason: chapter.end_reason,
        summary: endLabel(chapter.end_reason),
        redo: input.chapterIndex?.redo[chapter.attempt_id] ?? 0,
        blocks: attribute(
          blocks(rows, checks: checks, ended: chapter.ended_ms != nil),
          keep: false),
        liveLabel: live ? liveLabel(rows) : nil))
  }

  private static func matchesQuestion(_ row: EventRow, _ question: String?) -> Bool {
    guard let question else { return false }
    if row.text == question { return true }
    guard row.truncated && !row.partial else { return false }
    // The journal caps text at 8 KiB; TimelineModel caps assembled streams at
    // blockBytes. Both clip at a UTF-8 scalar boundary without a text marker.
    let bytes = Array(question.utf8.prefix(TimelineModel.blockBytes + 1))
    return [8192, TimelineModel.blockBytes].contains { limit in
      guard bytes.count > limit else { return false }
      var end = limit
      while end > 0 && bytes[end] & 0xc0 == 0x80 { end -= 1 }
      return row.text == String(decoding: bytes.prefix(end), as: UTF8.self)
    }
  }

  private static func merge(
    _ rows: [EventRow], into items: inout [TrunkItem], attempt: Int64, input: TrunkInput
  ) {
    guard let index = items.lastIndex(where: {
      if case .branch(let branch) = $0 { return branch.attemptID == attempt }
      return false
    }), case .branch(let branch) = items[index] else { return }
    let checks = input.checks.values.filter { $0.after_attempt_id == attempt }
      .sorted { $0.started_ms < $1.started_ms }
    let previous = branch.blocks.filter {
      if case .check = $0 { return false }
      if case .files = $0 { return false }
      return true
    }
    let merged = attribute(
      blocks(rows, checks: checks, ended: branch.endedMs != nil, before: previous), keep: false)
    items[index] = .branch(
      TrunkBranch(
        attemptID: branch.attemptID, title: branch.title, role: branch.role, symbol: branch.symbol, model: branch.model,
        provider: branch.provider, state: branch.state, startedMs: branch.startedMs, endedMs: branch.endedMs,
        endReason: branch.endReason, summary: branch.summary, redo: branch.redo, blocks: merged,
        liveLabel: branch.state == .now ? liveLabel(rows) ?? branch.liveLabel : nil))
  }

  // Ordered blocks of one attempt. Consecutive tool rows fold into one tally;
  // when the attempt ends, its modified files and Sitta checks close the chapter.
  // Running tools are left to the live line, and an ended chapter's file chips
  // replace its edit counts.
  static func blocks(
    _ rows: [EventRow], checks: [TimelineCheck], ended: Bool, before: [TrunkBlock] = []
  ) -> [TrunkBlock] {
    var out = before
    var files: [FileTouch] = []
    var toolItems: [String: ToolActivity] = [:]
    var toolOrder: [String] = []
    var references: [String: TimelineReference] = [:]
    var toolBlockID: String?
    func flushTools() {
      guard let id = toolBlockID else { return }
      var tally = ToolTally()
      for key in toolOrder {
        guard let activity = toolItems[key] else { continue }
        if activity.metadata.kind == .command || activity.metadata.command != nil {
          tally.records.append(CommandRecord(id: key, command: activity.metadata.command,
            directory: activity.metadata.working_directory, reference: references[key],
            running: activity.status == .running, failed: activity.status == .failed))
        }
        let paths = activity.metadata.targets.isEmpty ? [key] : activity.metadata.targets.map(\.path)
        switch activity.status {
        case .failed: tally.failed += 1
        case .declined: tally.declined += 1
        case .running: continue
        case .completed:
          switch activity.metadata.kind {
          case .read: tally.read.formUnion(paths)
          case .search: tally.searches += 1
          case .modify: tally.modified.formUnion(paths)
          case .command, .other: tally.commands += 1
          }
        }
      }
      if ended { tally.modified = [] }
      if !tally.isEmpty { out.append(.tools(id: id, tally: tally)) }
      toolItems = [:]
      references = [:]
      toolOrder = []
      toolBlockID = nil
    }
    // Once the user confirms the run stopped, the warning that asked for it is resolved.
    let stopConfirmed = rows.contains { $0.kind == "cleanup" && $0.text == "Stop confirmed" }
    for row in rows {
      if case .tool(let activity) = row.payload {
        if toolBlockID == nil { toolBlockID = "tools-\(row.id)" }
        let key = activity.turn_id + "\u{0}" + activity.item_id
        if toolItems[key] == nil { toolOrder.append(key) }
        toolItems[key] = activity
        if let reference = row.reference { references[key] = reference }
        if activity.status == .completed && activity.metadata.kind == .modify {
          for target in activity.metadata.targets { touch(target, in: &files) }
        }
        continue
      }
      if case .roleCall(let role, let instructions) = row.payload {
        flushTools()
        out.append(.roleCall(id: row.id, role: role, instructions: instructions))
        continue
      }
      switch row.kind {
      case "thinking":
        flushTools()
        let seconds = both(row.startedMs, row.endedMs).map { Int(max(0, $0.1 - $0.0) / 1000) }
        out.append(
          .thinking(id: row.id, seconds: seconds, text: row.text, streaming: row.status == .streaming))
      case "output":
        flushTools()
        guard !row.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { continue }
        out.append(.output(id: row.id, text: row.text, streaming: row.status == .streaming))
      case "explanation", "answer", "response", "result":
        flushTools()
        guard !row.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { continue }
        let text = row.kind == "response" && !row.detail.isEmpty
          ? row.text + "\n\n" + row.detail : row.text
        out.append(
          .prose(
            id: row.id, text: text, streaming: row.status == .streaming,
            interrupted: row.status == .interrupted, author: author(row)))
      case "handoff":
        flushTools()
        // Only a task model change is a model change; the core's other handoff rows
        // are accepted decisions and role transitions the trunk already draws.
        if case .taskModelChanged = row.payload {
          out.append(.modelChange(id: row.id, text: row.detail.isEmpty ? row.text : row.detail))
        } else {
          out.append(.status(id: row.id, text: row.text))
        }
      case "cleanup" where row.text == "Stop confirmed":
        flushTools()
        out.append(.status(id: row.id, text: "You confirmed the run stopped"))
      case "error":
        flushTools()
        if stopConfirmed && row.text == "Write termination confirmation needed" { continue }
        out.append(.error(id: row.id, text: row.detail.isEmpty ? row.text : row.detail))
      default:
        continue
      }
    }
    flushTools()
    out = out.grouped
    if ended && !files.isEmpty { out.append(.files(id: "files", files: files)) }
    out += checks.map(TrunkBlock.check)
    return out
  }

  static func liveLabel(_ rows: [EventRow]) -> String? {
    var latest: [String: ToolActivity] = [:]
    var order: [String] = []
    for row in rows {
      guard case .tool(let activity) = row.payload else { continue }
      let key = activity.turn_id + "\u{0}" + activity.item_id
      if latest[key] == nil { order.append(key) }
      latest[key] = activity
    }
    guard let key = order.last(where: { latest[$0]?.status == .running }),
      let activity = latest[key]
    else { return nil }
    let name = activity.metadata.targets.first.map { ($0.path as NSString).lastPathComponent }
    switch activity.metadata.kind {
    case .modify: return name.map { "Writing \($0)" } ?? "Writing a file"
    case .read: return name.map { "Reading \($0)" } ?? "Reading a file"
    case .search: return "Searching"
    case .command, .other:
      guard let command = activity.metadata.command?.split(whereSeparator: \.isNewline).first else {
        return "Running a command"
      }
      return "Running " + (command.count > 48 ? command.prefix(47) + "…" : String(command))
    }
  }

  private static func touch(_ target: ToolMetadata.Target, in files: inout [FileTouch]) {
    if let index = files.firstIndex(where: { $0.path == target.path }) {
      // Counts add up only while every patch reported them; otherwise unknown.
      files[index].additions = both(files[index].additions, target.additions).map { $0.0 + $0.1 }
      files[index].deletions = both(files[index].deletions, target.deletions).map { $0.0 + $0.1 }
    } else {
      files.append(
        // Tool metadata does not say whether a file is new; the changes pane does.
        FileTouch(path: target.path, additions: target.additions, deletions: target.deletions))
    }
  }

  // Rows outside any attempt: the request, follow-ups, waits and gaps.
  private static func trunkLevel(_ row: EventRow, _ input: TrunkInput) -> TrunkItem? {
    switch row.kind {
    case "task":
      if let reference = row.reference, reference.kind == .message {
        let id = reference.id
        // Queued follow-ups wait above the message box until delivered.
        if input.messages[id]?.state == .pending || input.messages[id]?.deleted == true { return nil }
        return .user(
          id: row.id, text: input.messages[id]?.text ?? row.detail, delivery: deliveryLabel(input.messages[id]?.state))
      }
      if row.payload == .taskRequested {
        let text = row.detail.isEmpty ? (input.task?.request ?? "") : row.detail
        return text.isEmpty
          ? nil
          : .user(
            id: row.id, text: text,
            delivery: input.task?.initial_delivery?.state == .pending
              ? "Not started" : deliveryLabel(input.task?.initial_delivery?.state))
      }
      return row.payload == .taskResumed ? .notice(id: row.id, text: row.text) : nil
    case "waiting":
      return .notice(id: row.id, text: row.detail.isEmpty ? row.text : row.detail)
    case "error":
      return .problem(id: row.id, text: row.detail.isEmpty ? row.text : row.detail)
    case "gap":
      return .gap(id: row.id, text: row.text)
    default:
      return nil
    }
  }

  static func deliveryLabel(_ state: MessageDelivery.State?) -> String? {
    switch state {
    case .cancelled: "Not sent"
    case .pending, .delivered, .handled, nil: nil
    }
  }

  static func endLabel(_ reason: AttemptEndReason?) -> String? {
    switch reason {
    case .completed: "Back to the Lead"
    case .continuing: "Continued"
    case .checksFailedReturn: "Returned after failed checks"
    case .awaitingResponse: "Waiting for a response"
    case .cancelled: "Stopped"
    case .error: "Stopped on an error"
    case nil: nil
    }
  }
}

// Elapsed time with its units, "45s", "2m 50s", "1h 4m", so it never reads as a clock time.
enum Clock {
  static func format(_ ms: Int64) -> String {
    let seconds = max(0, ms / 1000)
    if seconds < 60 { return "\(seconds)s" }
    if seconds < 3600 { return "\(seconds / 60)m \(seconds % 60)s" }
    return "\(seconds / 3600)h \(seconds % 3600 / 60)m"
  }
}

private func both<A, B>(_ a: A?, _ b: B?) -> (A, B)? {
  guard let a, let b else { return nil }
  return (a, b)
}
