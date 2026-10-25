import Foundation

@testable import NativeFixtures
@testable import Sitta

private func source(_ attempt: Int64, _ role: String, model: String = "gpt-6-astra", function: String? = nil) -> String {
  #"{"attempt_id":\#(attempt),"role":"\#(role)","provider":"openai","model":"\#(model)","function":\#(function.map { "\"\($0)\"" } ?? "null")}"#
}
private func chapter(
  _ attempt: Int64, role: String, name: String, symbol: String, started: Int64,
  ended: Int64? = nil, reason: String? = nil, parent: Int64? = nil,
  model: String = "gpt-6-astra", function: String? = nil
) -> JSON {
  fixtureJSON(
    #"""
    {"attempt_id":\#(attempt),"source":\#(source(attempt, role, model: model, function: function)),"role_name":"\#(name)",
     "role_symbol":"\#(symbol)","instructions":"\#(name) scope","parent_attempt":\#(parent.map(String.init) ?? "null"),
     "started_ms":\#(started),"ended_ms":\#(ended.map(String.init) ?? "null"),
     "end_reason":\#(reason.map { "\"\($0)\"" } ?? "null")}

    """#)
}
private func row(_ seq: Int, attempt: Int64?, role: String = "implementation", kind: String,
  text: String = "", detail: String = "", payload: String? = nil, stream: String? = nil,
  reference: String? = nil, model: String = "gpt-6-astra", truncated: Bool = false
) -> JSON {
  var fields: [String: JSON] = [
    "seq": .integer(Int64(seq)), "at_ms": .integer(Int64(seq)),
    "source": attempt.map { fixtureJSON(source($0, role, model: model)) } ?? .null,
    "kind": .string(kind), "text": .string(text), "detail": .string(detail),
    "reference": reference.map(fixtureJSON) ?? .null, "truncated": .bool(truncated),
  ]
  if let payload { fields["payload"] = fixtureJSON(payload) }
  if let stream { fields["stream"] = fixtureJSON(stream) }
  return .object(fields)
}
private func tool(_ item: String, status: String, kind: String, path: String,
  additions: String = "null", deletions: String = "null"
) -> String {
  #"""
  {"kind":"tool","activity":{"turn_id":"t","item_id":"\#(item)","status":"\#(status)",
   "metadata":{"kind":"\#(kind)","targets":[{"path":"\#(path)","additions":\#(additions),
   "deletions":\#(deletions)}],"working_directory":null,"command":null}}}
  """#
}
private func check(_ id: Int64, after: Int64, state: String) -> JSON {
  fixtureJSON(
    #"""
    {"command_id":\#(id),"after_attempt_id":\#(after),"command":{"program":"pnpm",
     "args":["vitest"],"directory":"."},"working_directory":".","state":"\#(state)",
     "counts":null,"started_ms":5000,"ended_ms":5600,"duration_ms":600,"exit_code":1,
     "stdout":{"text":"","truncated":false},"stderr":{"text":"✕ retry","truncated":false}}
    """#)
}
private func page(
  _ entries: [JSON], seq: Int64, chapters: [JSON] = [], checks: [JSON] = [],
  messages: [JSON] = [], priorGap: Bool = false
) -> TimelinePage {
  guard case .object(var fields) = fixturePage(entries, seq: seq, capturing: true, state: "Running")
  else { fatalError() }
  fields["chapters"] = .array(chapters)
  fields["checks"] = .array(checks)
  fields["messages"] = .array(messages)
  fields["prior_history_unavailable"] = .bool(priorGap)
  return fixtureDecode(TimelinePage.self, .object(fields))
}
private func build(_ timeline: TimelineModel, lead: String?, running: Bool = true,
  question: String? = nil
) -> [TrunkItem] {
  var input = TrunkInput(
    task: timeline.task, rows: timeline.rows, chapters: timeline.chapters,
    checks: timeline.checks, messages: timeline.messages)
  var timeline = timeline
  input.chapterIndex = timeline.chapterIndex()
  input.leadRole = lead
  input.historyGap = timeline.historyGap
  input.running = running
  input.question = question
  return TrunkBuilder.items(input)
}

// A tool line counts files once each and names what it counted.
private func checkToolPhrases() {
  let rows = [
    row(1, attempt: 2, kind: "tool", payload: tool("a", status: "Completed", kind: "read", path: "api.py")),
    row(2, attempt: 2, kind: "tool", payload: tool("b", status: "Completed", kind: "read", path: "api.py")),
    row(3, attempt: 2, kind: "tool", payload: tool("c", status: "Completed", kind: "read", path: "web.py")),
    row(4, attempt: 2, kind: "tool", payload: tool("d", status: "Completed", kind: "search", path: "src")),
    row(5, attempt: 2, kind: "tool", payload: tool("e", status: "Completed", kind: "modify", path: "api.py")),
    row(6, attempt: 2, kind: "tool", payload: tool("f", status: "Failed", kind: "command", path: ".")),
  ]
  var timeline = TimelineModel()
  timeline.apply(page(rows, seq: 6))
  let blocks = TrunkBuilder.blocks(timeline.rows, checks: [], ended: false)
  let phrases = WorkLine.tally(blocks).phrases
  precondition(phrases.map(\.text) == ["Read 2 files", "Searched 1 time", "Edited 1 file", "1 failed"], "\(phrases)")
  precondition(phrases.last?.tone == .failed)
}

@main struct TrunkTests {
  static func main() {
    checkIncrementalProjection()
    checkWindowProjectionChanges()
    checkInterleavedIdentity()
    checkRetainedWindowFacts()
    checkToolPhrases()
    checkLongQuestionIsShownOnce()
    checkStructuredQuestionHistory()
    var timeline = TimelineModel()
    timeline.apply(page([
      row(1, attempt: nil, kind: "task", text: "Task", detail: "Fix the greeting", payload: #"{"kind":"task_requested"}"#),
      row(2, attempt: 1, role: "lead", kind: "answer", text: "I will ask the implementation role."),
      row(3, attempt: 1, role: "lead", kind: "handoff", text: "Implementation", payload: #"{"kind":"role_call","role":"implementation","instructions":"Fix the greeting","purpose":"work"}"#),
      row(4, attempt: 2, kind: "tool", payload: tool("edit",status: "Completed",kind: "modify",path: "api.py",additions:"1",deletions:"1")),
      row(5, attempt: 2, kind: "answer", text: "Fixed and checked."),
      row(6, attempt: 1, role: "lead", kind: "answer", text: "The greeting now strips whitespace."),
    ],seq:6,chapters:[
      chapter(1,role:"lead",name:"Lead",symbol:"compass",started:1,ended:8,reason:"completed"),
      chapter(2,role:"implementation",name:"Implementation",symbol:"code",started:3,ended:6,reason:"completed",parent:1),
    ]))
    let items = build(timeline,lead:"lead",running:false)
    precondition(items.count == 4)
    guard case .user = items[0], case .lead(let before) = items[1],
      case .branch(let worker) = items[2], case .lead(let after) = items[3]
    else { fatalError("Role execution must stay between lead segments") }
    precondition(items[1].id != items[3].id)
    precondition(before.kind == .plan && after.kind == .final)
    guard case .roleCall(_,"implementation","Fix the greeting") = before.blocks.last
    else { fatalError("Missing plain role instruction") }
    precondition(worker.title == "Implementation scope")
    precondition(after.blocks.contains { if case .prose(_,"The greeting now strips whitespace.",_,_,_) = $0 { true } else { false } })
    precondition(worker.blocks.contains { if case .files(_,let files) = $0 { files.first?.additions == 1 } else { false } })
    let asking = build(timeline, lead: "lead", running: false,
      question: "The greeting now strips whitespace.")
    precondition(asking.filter { if case .question = $0 { true } else { false } }.count == 1)
    precondition(!asking.contains { item in
      guard case .lead(let lead) = item else { return false }
      return lead.blocks.contains {
        if case .prose(_, "The greeting now strips whitespace.", _, _, _) = $0 { true } else { false }
      }
    })
    // Calling the lead's own role is a nested worker, not another trunk session.
    let child = fixtureDecode(AttemptChapter.self,chapter(3,role:"lead",name:"Lead",symbol:"compass",started:9,parent:1))
    var input = TrunkInput();input.leadRole="lead"
    precondition(!TrunkBuilder.isLead(child,input))
    // Unknown events do not become task requests or answers.
    var unknown=TimelineModel()
    unknown.apply(page([row(1,attempt:nil,kind:"task",text:"Task requested")],seq:1))
    precondition(build(unknown,lead:nil).isEmpty)
  }
}

private func checkStructuredQuestionHistory() {
  let choices = "- Keep: Keep the current behavior\n- Trim: Trim surrounding whitespace"
  let longQuestion = String(repeating: "검토", count: 2000) + " Which option?"
  let prefix = String(repeating: "검토", count: 1365) // 8190 bytes, before the 8 KiB boundary.
  for (question, saved, truncated) in [
    ("Which approach?", "Which approach?", false),
    (longQuestion, prefix, true),
  ] {
    var timeline = TimelineModel()
    timeline.apply(page([
      row(1, attempt: 1, role: "lead", kind: "response", text: saved, detail: choices,
        truncated: truncated),
    ], seq: 1, chapters: [
      chapter(1, role: "lead", name: "Lead", symbol: "compass", started: 1, ended: 2),
    ]))
    let pending = build(timeline, lead: "lead", running: false, question: question)
    precondition(pending.filter {
      if case .question(_, let text, _) = $0 { return text == question }
      return false
    }.count == 1)
    precondition(!pending.contains {
      guard case .lead(let lead) = $0 else { return false }
      return lead.blocks.contains { if case .prose = $0 { true } else { false } }
    })
    let answered = build(timeline, lead: "lead", running: false)
    let prose = answered.flatMap { item -> [String] in
      guard case .lead(let lead) = item else { return [] }
      return lead.blocks.compactMap {
        if case .prose(_, let text, _, _, _) = $0 { return text }
        return nil
      }
    }
    precondition(prose == [saved + "\n\n" + choices])
    precondition(!answered.contains { if case .question = $0 { true } else { false } })
  }
  var shortPrefix = TimelineModel()
  shortPrefix.apply(page([
    row(1, attempt: 1, role: "lead", kind: "response", text: "검토", detail: choices,
      truncated: true),
  ], seq: 1, chapters: [
    chapter(1, role: "lead", name: "Lead", symbol: "compass", started: 1, ended: 2),
  ]))
  precondition(build(shortPrefix, lead: "lead", running: false, question: longQuestion).contains {
    guard case .lead(let lead) = $0 else { return false }
    return lead.blocks.contains {
      if case .prose(_, let text, _, _, _) = $0 { return text == "검토\n\n" + choices }
      return false
    }
  })
}

private func checkLongQuestionIsShownOnce() {
  // The byte bound splits a multibyte scalar; the visible prefix must match
  // the actual TimelineModel clipping, without swallowing ordinary prose.
  let question = String(repeating: "검토", count: TimelineModel.blockBytes) + " Which option?"
  let other = String(repeating: "Other progress. ", count: TimelineModel.blockBytes)
  var timeline = TimelineModel()
  timeline.apply(page([
    row(1, attempt: 1, role: "lead", kind: "explanation", text: "검토"),
    row(2, attempt: 1, role: "lead", kind: "explanation", text: other),
    row(3, attempt: 1, role: "lead", kind: "explanation", text: question),
  ], seq: 3, chapters: [
    chapter(1, role: "lead", name: "Lead", symbol: "compass", started: 1, ended: 4),
  ]))
  precondition(timeline.rows[2].truncated && timeline.rows[2].text.utf8.count < TimelineModel.blockBytes)
  let items = build(timeline, lead: "lead", running: false, question: question)
  let prose = items.flatMap { item -> [String] in
    guard case .lead(let lead) = item else { return [] }
    return lead.blocks.compactMap {
      if case .prose(_, let text, _, _, _) = $0 { return text }
      return nil
    }
  }
  precondition(prose == ["검토", timeline.rows[1].text])
  precondition(items.filter {
    if case .question(_, let text, _) = $0 { return text == question }
    return false
  }.count == 1)
  // A prefix without explicit truncation is a separate statement.
  var input = TrunkInput(rows: timeline.rows, chapters: timeline.chapters)
  input.leadRole = "lead"; input.question = question
  input.rows[2].truncated = false
  precondition(TrunkBuilder.items(input).contains {
    guard case .lead(let lead) = $0 else { return false }
    return lead.blocks.contains {
      if case .prose(_, let text, _, _, _) = $0 { return text == timeline.rows[2].text }
      return false
    }
  })
}

private func checkRetainedWindowFacts() {
  var timeline = TimelineModel()
  var allChapters: [Int64: AttemptChapter] = [:]
  var allChecks: [Int64: TimelineCheck] = [:]
  var allMessages: [Int64: MessageDelivery] = [:]
  for i in 1...600 {
    let id = Int64(i)
    let role = i % 3 == 0 ? "lead" : "worker"
    let c = chapter(id, role: role, name: role, symbol: "compass", started: id,
      ended: id + 1, reason: "completed",
      function: i == 1 ? "__lead_conversation" : nil)
    let receipt = fixtureJSON("{\"message_id\":\(i),\"state\":\"delivered\"}")
    let command = check(id, after: id, state: "passed")
    allChapters[id] = fixtureDecode(AttemptChapter.self, c)
    allChecks[id] = fixtureDecode(TimelineCheck.self, command)
    allMessages[id] = fixtureDecode(MessageDelivery.self, receipt)
    timeline.apply(page([
      row(i, attempt: id, role: role, kind: "answer", text: "saved",
        reference: "{\"kind\":\"message\",\"id\":\(i)}")
    ], seq: id, chapters: [c], checks: [command], messages: [receipt]))
  }
  precondition(timeline.rows.count == 200 && timeline.chapters.count == 200)
  precondition(timeline.checks.count == 200 && timeline.messages.count == 200)
  var full = TrunkInput(task: timeline.task, rows: timeline.rows, chapters: allChapters,
    checks: allChecks, messages: allMessages)
  full.leadRole = "lead"
  full.historyGap = timeline.historyGap
  full.running = false
  // Same output as keeping every full historical record: first/last Lead,
  // repeated scope counts, conversation authors and checks must not change.
  precondition(build(timeline, lead: "lead", running: false) == TrunkBuilder.items(full))
  let revision = timeline.changesRevision
  timeline.apply(page([], seq: 600, chapters: [
    chapter(601, role: "worker", name: "worker", symbol: "compass", started: 601)
  ]))
  precondition(timeline.chapters[601] != nil) // Active attempt with no visible row.
  precondition(timeline.changesRevision == revision)
  // A historical page can reload the original records without the live cache.
  var history = TimelineModel()
  history.apply(page([row(1, attempt: 1, role: "worker", kind: "answer", text: "saved")],
    seq: 1, chapters: [fixtureJSON(String(data: try! JSONEncoder().encode(allChapters[1]!), encoding: .utf8)!) ]))
  precondition(history.chapters[1]?.instructions == "worker scope")
}

private func projectionInput(_ timeline: inout TimelineModel, lead: String = "lead", running: Bool = true,
  question: String? = nil) -> TrunkInput {
  TrunkInput(task: timeline.task, rows: timeline.rows, chapters: timeline.chapters, checks: timeline.checks,
    messages: timeline.messages, chapterIndex: timeline.chapterIndex(), leadRole: lead,
    historyGap: timeline.historyGap, running: running, question: question)
}

private func checkIncrementalProjection() {
  var timeline = TimelineModel()
  var projection = TrunkProjection()
  func compare(lead: String = "lead", running: Bool = true, question: String? = nil, history: Bool = false) {
    let input = projectionInput(&timeline, lead: lead, running: running, question: question)
    let changes = timeline.takeChanges()
    if history { _ = projection.prepend(input, changes: changes) }
    else { _ = projection.update(input, changes: changes) }
    precondition(projection.entries.map(\.value) == TrunkBuilder.items(input), "Incremental order/content diverged")
  }
  timeline.apply(page([
    row(1, attempt: nil, kind: "task", detail: "Request", payload: #"{"kind":"task_requested"}"#),
    row(2, attempt: 1, role: "lead", kind: "answer", text: "Plan"),
    row(3, attempt: 2, kind: "answer", text: "**Report**"),
    row(4, attempt: 1, role: "lead", kind: "answer", text: "Done"),
  ], seq: 4, chapters: [
    chapter(1, role: "lead", name: "Lead", symbol: "compass", started: 1),
    chapter(2, role: "implementation", name: "Implementation", symbol: "code", started: 2),
  ]))
  compare()
  let initial = projection.entries
  precondition(initial.allSatisfy { $0.firstRevision == 0 })
  timeline.apply(page([row(5, attempt: 2, kind: "thinking", text: "More work")], seq: 5))
  compare()
  let unchanged = projection.entries.filter { $0.id != "branch-2" }
  precondition(unchanged == initial.filter { $0.id != "branch-2" }, "Unchanged chapters keep revisions")
  precondition(projection.entries.first { $0.id == "branch-2" }!.revision > initial.first { $0.id == "branch-2" }!.revision)
  precondition(projection.entries.first { $0.id == "branch-2" }!.summary == ParsedMarkdown.inline("**Report**"))
  let stable = projection.entries
  compare()
  precondition(projection.entries == stable)
  compare(running: false, question: "Done")
  compare(running: true)
  timeline.apply(page([row(6, attempt: 3, kind: "answer", text: "New role")], seq: 6,
    chapters: [chapter(3, role: "implementation", name: "Implementation", symbol: "code", started: 3)]))
  compare()
  precondition(projection.entries.first { $0.id == "branch-3" }!.firstRevision > 0)

  // Replay the recorded journal in small pages, including replacement/appending
  // streams, repeated tool identities, interleaved roles and eviction at 200 rows.
  let recording = recordedTask4()
  precondition(recording.entries.count == 586 && recording.chapters.count == 8)
  timeline = TimelineModel(); projection = TrunkProjection()
  for entry in recording.entries {
    let chapters = recording.chapters.filter { $0.started_ms <= entry.at_ms }.map { chapter in
      let ended = chapter.ended_ms.flatMap { $0 <= entry.at_ms ? $0 : nil }
      return AttemptChapter(attempt_id: chapter.attempt_id, source: chapter.source,
        role_name: chapter.role_name, role_symbol: chapter.role_symbol, instructions: chapter.instructions,
        parent_attempt: chapter.parent_attempt, started_ms: chapter.started_ms,
        ended_ms: ended, end_reason: ended == nil ? nil : chapter.end_reason)
    }
    let page = TimelinePage(chapters: chapters, checks: recording.checks, messages: recording.messages,
      cursor: TimelineCursor(journal: recording.cursor.journal, task_id: 4, seq: entry.seq), entries: [entry],
      has_more: true, omitted_through: nil, prior_history_unavailable: false,
      capture_unfinished: true, task: recording.task)
    timeline.apply(page)
    compare(lead: "role-1")
  }
  // Metadata can close a pending, rowless chapter while its running check
  // still keeps it in Timeline. Its empty section must disappear.
  timeline = TimelineModel(); projection = TrunkProjection()
  guard case .object(var runningCheck) = check(1, after: 9, state: "running") else { fatalError() }
  runningCheck["ended_ms"] = .null
  timeline.apply(page([], seq: 0, chapters: [chapter(9, role: "implementation", name: "Work", symbol: "code", started: 1)],
    checks: [.object(runningCheck)]))
  compare()
  precondition(projection.entries.count == 1)
  timeline.apply(page([], seq: 0, chapters: [chapter(9, role: "implementation", name: "Work", symbol: "code", started: 1,
    ended: 5, reason: "completed")]))
  compare()
  precondition(projection.entries.isEmpty)
  // The host returns chapter facts for the requested page. In the recording,
  // the third older page introduces chapter 7, which used to invalidate all
  // cached chapters. Count calls to the full builder, not just changed values.
  var fullRebuilds = 0
  timeline = TimelineModel()
  projection = TrunkProjection(buildAll: { plan, input in
    fullRebuilds += 1
    return TrunkProjection.allItems(plan, input)
  })
  var insertedPages = 0
  for start in [500, 400, 300, 200] {
    let entries = Array(recording.entries[start..<min(start + 100, recording.entries.count)])
    let attempts = Set(entries.compactMap { $0.source?.attempt_id })
    let page = TimelinePage(chapters: recording.chapters.filter { attempts.contains($0.attempt_id) },
      checks: recording.checks, messages: recording.messages, cursor: recording.cursor, entries: entries,
      has_more: false, omitted_through: nil, prior_history_unavailable: false,
      capture_unfinished: false, task: recording.task)
    if start == 500 {
      timeline.apply(page)
      compare(lead: "role-1", running: false)
      precondition(fullRebuilds == 1, "The initial projection exercises the full builder")
      fullRebuilds = 0
    } else {
      timeline.prepend(page)
      compare(lead: "role-1", running: false, history: true)
      insertedPages += 1
    }
  }
  precondition(insertedPages == 3 && fullRebuilds == 0,
    "Three earlier pages from the 586-entry recording must cause zero full rebuilds")

  // A full saved history is loaded backwards. Once joined, all 586 entries
  // participate in the same projection, with stream identities merged at page edges.
  timeline = TimelineModel(); projection = TrunkProjection()
  for start in stride(from: 500, through: 0, by: -100) {
    let entries = Array(recording.entries[start..<min(start + 100, recording.entries.count)])
    let page = TimelinePage(chapters: recording.chapters, checks: recording.checks, messages: recording.messages,
      cursor: recording.cursor, entries: entries, has_more: false, omitted_through: nil,
      prior_history_unavailable: false, capture_unfinished: false, task: recording.task)
    if start == 500 { timeline.apply(page) } else { timeline.prepend(page) }
    compare(lead: "role-1", running: false, history: true)
  }
  precondition(timeline.rows.count > 200)
  precondition(projection.entries.allSatisfy { $0.firstRevision == 0 }, "Earlier history is never a live arrival")
}

// Removing a row moves slots without invalidating every chapter. Opening rows
// retain their identity as their array indexes move, too.
private func checkWindowProjectionChanges() {
  var timeline = TimelineModel()
  var projection = TrunkProjection()
  let entries = [
    row(1, attempt: nil, kind: "task", detail: "Request", payload: #"{"kind":"task_requested"}"#),
    row(2, attempt: nil, kind: "waiting", text: "Waiting"),
  ] + (3...200).map { sequence in
    row(sequence, attempt: sequence <= 70 ? 1 : sequence <= 130 ? 2 : 3,
      role: sequence <= 70 ? "lead" : "implementation", kind: "answer", text: "Row \(sequence)")
  }
  timeline.apply(page(entries, seq: 200, chapters: [
    chapter(1, role: "lead", name: "Lead", symbol: "compass", started: 1),
    chapter(2, role: "implementation", name: "Work", symbol: "code", started: 2),
    chapter(3, role: "implementation", name: "Work", symbol: "code", started: 3),
  ]))
  func compare(_ changes: TimelineModel.Changes) {
    let input = projectionInput(&timeline)
    _ = projection.update(input, changes: changes)
    precondition(projection.entries.map(\.value) == TrunkBuilder.items(input))
  }
  compare(timeline.takeChanges())
  let waiting = projection.entries.first { $0.id == "event-2" }!
  let untouched = projection.entries.first { $0.id == "branch-2" }!
  for sequence in 201...203 {
    timeline.apply(page([row(sequence, attempt: 3, kind: "answer", text: "New \(sequence)")], seq: Int64(sequence)))
    let changes = timeline.takeChanges()
    precondition(changes.rowOrder && !changes.structure, "Moving the row window must not rebuild all chapters")
    precondition(changes.attempts == (sequence == 203 ? [1, 3] : [3]))
    compare(changes)
    if sequence == 201 { precondition(projection.entries.first { $0.id == waiting.id } == waiting) }
    precondition(projection.entries.first { $0.id == untouched.id } == untouched)
  }
  // Earlier rows from an already known chapter do not change the chapter index.
  timeline.prepend(page([row(3, attempt: 1, role: "lead", kind: "answer", text: "Earlier")], seq: 3))
  let changes = timeline.takeChanges()
  precondition(changes.rowOrder && !changes.structure && changes.attempts == [1])
  compare(changes)
  // The host reports a persisted prune only after it passes this reader's
  // cursor. All earlier rows disappear, while active rowless chapters remain.
  let pruned = fixtureDecode(TimelinePage.self,
    fixturePage([], seq: 204, omitted: 204, capturing: true, state: "Running"))
  timeline.apply(pruned)
  let removed = timeline.takeChanges()
  precondition(timeline.rows.isEmpty && removed.rowOrder && removed.attempts == [1, 2, 3])
  compare(removed)
}

private func checkInterleavedIdentity() {
  var timeline = TimelineModel()
  timeline.apply(page([
    row(6, attempt: 8, kind: "answer", text: "Worker started"),
    row(8, attempt: 7, role: "lead", kind: "answer", text: "Lead progress"),
    row(9, attempt: 8, kind: "answer", text: "Worker finished"),
  ], seq: 9, chapters: [
    chapter(7, role: "lead", name: "Lead", symbol: "compass", started: 1),
    chapter(8, role: "implementation", name: "Work", symbol: "code", started: 2, parent: 7),
  ]))
  let input = projectionInput(&timeline)
  let full = TrunkBuilder.items(input)
  guard case .branch(let branch) = full[0], case .lead(let lead) = full[1] else { preconditionFailure() }
  func prose(_ blocks: [TrunkBlock]) -> [String] {
    blocks.compactMap { if case .prose(_, let text, _, _, _) = $0 { return text }; return nil }
  }
  precondition(prose(branch.blocks) == ["Worker started", "Worker finished"])
  precondition(prose(lead.blocks) == ["Lead progress"], "A matching event suffix is not an attempt identity")
  var projection = TrunkProjection()
  _ = projection.update(input, changes: timeline.takeChanges())
  precondition(projection.entries.map(\.value) == full)
}
