import Foundation

@testable import NativeFixtures
@testable import Sitta

private func source(_ attempt: Int64, _ role: String, model: String = "gpt-6-astra", function: String? = nil) -> String {
  #"{"attempt_id":\#(attempt),"role":"\#(role)","provider":"openai","model":"\#(model)","function":\#(function.map { "\"\($0)\"" } ?? "null")}"#
}
private func chapter(
  _ attempt: Int64, role: String, name: String, symbol: String, started: Int64,
  ended: Int64? = nil, reason: String? = nil, handoff: String? = nil,
  model: String = "gpt-6-astra", function: String? = nil, assessment: String? = nil
) -> JSON {
  fixtureJSON(
    #"""
    {"attempt_id":\#(attempt),"source":\#(source(attempt, role, model: model, function: function)),"role_name":"\#(name)",
     "role_symbol":"\#(symbol)","planned_work":{"plan_revision":1,"responsibility":
     {"role":"\#(role)","scope":"\#(name) scope","acceptance":"done","requires_review":false}},
     "started_ms":\#(started),"ended_ms":\#(ended.map(String.init) ?? "null"),
     "end_reason":\#(reason.map { "\"\($0)\"" } ?? "null"),"assessment":\#(assessment ?? "null"),
     "handoff":\#(handoff ?? "null")}
    """#)
}
private func row(_ seq: Int, attempt: Int64?, role: String = "implementation", kind: String,
  text: String = "", detail: String = "", payload: String? = nil, stream: String? = nil,
  reference: String? = nil, model: String = "gpt-6-astra"
) -> JSON {
  var fields: [String: JSON] = [
    "seq": .integer(Int64(seq)), "at_ms": .integer(Int64(seq)),
    "source": attempt.map { fixtureJSON(source($0, role, model: model)) } ?? .null,
    "kind": .string(kind), "text": .string(text), "detail": .string(detail),
    "reference": reference.map(fixtureJSON) ?? .null, "truncated": .bool(false),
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

@main struct TrunkTests {
  static func main() {
    checkRetainedWindowFacts()
    var structured = TimelineModel()
    structured.apply(page([
      row(1, attempt: nil, kind: "task", text: "Any resume caption", payload: #"{"kind":"task_resumed"}"#),
      row(2, attempt: nil, kind: "task", text: "작업 요청", detail: "Not a request event"),
      row(3, attempt: nil, kind: "task", text: "작업 재개"),
    ], seq: 3))
    let structuredItems = build(structured, lead: nil, running: false)
    precondition(structuredItems.count == 1)
    guard case .notice(_, "Any resume caption") = structuredItems[0] else { fatalError("structured event required") }
    let handoff = #"{"from":"orchestrator","to":"implementation","reason":"원인이 맞음"}"#
    var timeline = TimelineModel()
    timeline.apply(
      page(
        [
          row(1, attempt: nil, kind: "task", text: "Any request caption", detail: "중복 청구를 막아 주세요", payload: #"{"kind":"task_requested"}"#),
          row(2, attempt: 1, role: "orchestrator", kind: "answer", text: "계획을 세웠습니다"),
          row(3, attempt: 2, kind: "tool",
            payload: tool("a", status: "Running", kind: "modify", path: "src/retry.ts")),
          row(4, attempt: 2, kind: "tool",
            payload: tool("a", status: "Completed", kind: "modify", path: "src/retry.ts",
              additions: "38", deletions: "6")),
          row(5, attempt: 2, kind: "tool",
            payload: tool("b", status: "Completed", kind: "modify", path: "src/Button.tsx")),
          row(6, attempt: 2, kind: "tool",
            payload: tool("c", status: "Failed", kind: "command", path: ".")),
          row(7, attempt: 2, kind: "thinking", text: "생각 중",
            stream: #"{"turn_id":"t","item_id":"th","part":0,"operation":"replace","status":"complete","started_ms":null,"ended_ms":9000}"#),
          row(8, attempt: nil, kind: "task", text: "사용자 메시지", detail: "버튼은 그대로",
            reference: #"{"kind":"message","id":7}"#),
        ], seq: 8,
        chapters: [
          chapter(1, role: "orchestrator", name: "Lead", symbol: "compass", started: 100,
            ended: 200, reason: "continuing", handoff: handoff),
          chapter(2, role: "implementation", name: "Implementation", symbol: "code", started: 300,
            ended: 900, reason: "checks_failed_return"),
        ],
        checks: [check(5, after: 2, state: "failed")],
        messages: [fixtureJSON(#"{"message_id":7,"state":"pending","delivered_ms":null,"attempt_id":null}"#)]
      ))

    var receipts = TimelineModel()
    receipts.apply(page([
      row(1, attempt: nil, kind: "task", text: "Message", detail: "original",
        reference: #"{"kind":"message","id":7}"#)
    ], seq: 1, messages: [fixtureJSON(#"{"message_id":7,"state":"delivered","text":"edited","delivered_ms":null,"attempt_id":null}"#)]))
    guard case .user(_, "edited", _) = build(receipts, lead: nil)[0] else {
      fatalError("receipt text must replace cached original text")
    }
    receipts.apply(page([], seq: 2, messages: [fixtureJSON(#"{"message_id":7,"state":"cancelled","text":"","deleted":true,"delivered_ms":null,"attempt_id":null}"#)]))
    precondition(build(receipts, lead: nil).isEmpty)

    // The Lead is known only from the execution snapshot, never from the role name.
    let unknownLead = build(timeline, lead: nil)
    precondition(!unknownLead.contains { if case .lead = $0 { return true } else { return false } })
    let items = build(timeline, lead: "orchestrator")
    guard case .user(_, let request, _) = items[0], request == "중복 청구를 막아 주세요" else {
      fatalError("initial request first: \(items)")
    }
    guard case .lead(let lead) = items[1], lead.kind == .plan,
      lead.handoffName == "Implementation", lead.handoffSymbol == .code
    else { fatalError("plan lead: \(items[1])") }
    guard case .branch(let branch) = items[2] else { fatalError("branch: \(items[2])") }
    precondition(branch.title == "Implementation scope" && branch.symbol == .code)
    precondition(branch.state == .done && branch.endReason == .checksFailedReturn)

    // A tool item counts once at its latest status; failures stay separate. An ended
    // chapter's file chips replace its edit count.
    let tally = branch.blocks.steps.compactMap { if case .tools(_, let t) = $0 { t } else { nil } }.first
    precondition(tally?.modified == 0 && tally?.failed == 1)

    // The user's stop confirmation replaces the warning that asked for it.
    var stopTimeline = TimelineModel()
    stopTimeline.apply(page([
      row(1, attempt: 3, kind: "error", text: "Write termination confirmation needed", detail: "Confirm writes stopped."),
      row(2, attempt: 3, kind: "cleanup", text: "Stop confirmed"),
    ], seq: 2))
    let stopBlocks = TrunkBuilder.blocks(stopTimeline.rows, checks: [], ended: true)
    precondition(stopBlocks.count == 1)
    if case .status(_, let text) = stopBlocks[0] { precondition(text == "You confirmed the run stopped") } else { preconditionFailure() }
    var unconfirmed = TimelineModel()
    unconfirmed.apply(page([row(1, attempt: 3, kind: "error", text: "Write termination confirmation needed")], seq: 1))
    if case .error = TrunkBuilder.blocks(unconfirmed.rows, checks: [], ended: true).first {} else { preconditionFailure() }

    // Cleanup previews show eight targets; the timeline must keep every command
    // inspectable, including still-running and failed commands.
    var commandTimeline = TimelineModel()
    let commandRows = (1...17).map { id in
      row(id, attempt: 2, kind: "tool",
        payload: tool("cmd-\(id)", status: id == 17 ? "Running" : "Failed", kind: "command", path: "."),
        reference: "{\"kind\":\"tool\",\"id\":\(id)}")
    }
    commandTimeline.apply(page(commandRows, seq: 17))
    let records = TrunkBuilder.blocks(commandTimeline.rows, checks: [], ended: false).steps
      .flatMap { block -> [CommandRecord] in
        if case .tools(_, let tally) = block { return tally.records }
        return []
      }
    precondition(records.count == 17)
    precondition(records.map { $0.reference?.id } == (1...17).map { Int64($0) })
    precondition(records.allSatisfy { $0.reference?.kind == .tool })
    let readCommand = tool("read", status: "Completed", kind: "read", path: "README.md")
      .replacingOccurrences(of: "\"command\":null", with: "\"command\":\"cat README.md\"")
    commandTimeline.apply(page([row(18, attempt: 2, kind: "tool", payload: readCommand,
      reference: #"{"kind":"tool","id":18}"#)], seq: 18))
    let readRecords = TrunkBuilder.blocks(commandTimeline.rows, checks: [], ended: false).steps
      .flatMap { block -> [CommandRecord] in
        if case .tools(_, let tally) = block { return tally.records }
        return []
      }
    precondition(readRecords.last?.command == "cat README.md")
    precondition(readRecords.last?.reference == TimelineReference(kind: .tool, id: 18))

    // Line counts stay unknown unless the provider reported them.
    let files = branch.blocks.compactMap { if case .files(_, let f) = $0 { f } else { nil } }.first
    precondition(files?.first { $0.path == "src/retry.ts" }?.additions == 38)
    precondition(files?.first { $0.path == "src/Button.tsx" }?.additions == nil)

    // No observed start: thinking time is unknown, not zero.
    let thinking = branch.blocks.steps.compactMap { if case .thinking(_, let s, _, _) = $0 { s } else { nil } }
    precondition(thinking.isEmpty)
    precondition(branch.blocks.steps.contains { if case .thinking(_, nil, _, _) = $0 { true } else { false } })

    // Checks join the attempt they follow; a failed one keeps the branch open.
    precondition(branch.blocks.contains { if case .check(let c) = $0 { c.state == .failed } else { false } })
    precondition(!branch.foldedByDefault)

    // A follow-up still waiting for delivery stays out of the thread; the
    // message box shows it in its queue until the core delivers it.
    precondition(!items.dropFirst().contains { if case .user = $0 { return true } else { return false } })

    // Chapters merge by attempt ID across pages; a later page updates, never appends.
    timeline.apply(
      page(
        [
          row(9, attempt: 3, role: "verification", kind: "tool",
            payload: tool("d", status: "Running", kind: "modify", path: "src/payments/retry.ts"))
        ], seq: 9,
        chapters: [
          chapter(2, role: "implementation", name: "Implementation", symbol: "code", started: 300,
            ended: 900, reason: "completed"),
          chapter(3, role: "verification", name: "Verification", symbol: "shield_check",
            started: 1000),
        ],
        checks: [check(5, after: 2, state: "passed")]))
    precondition(timeline.chapters.count == 3 && timeline.chapters[2]?.end_reason == .completed)
    precondition(timeline.checks.count == 1 && timeline.checks[5]?.state == .passed)
    let later = build(timeline, lead: "orchestrator", question: "정책을 알려 주세요")
    // Only the handoff that started the running attempt is shown as live.
    guard case .lead(let planLead) = later[1], !planLead.handoffLive else { fatalError("stale live") }
    guard case .branch(let finished) = later[2] else { fatalError() }
    precondition(finished.foldedByDefault)
    guard case .branch(let current) = later[3] else { fatalError("running: \(later)") }
    precondition(current.state == .now && current.liveLabel == "Writing retry.ts")
    // A running chapter shows no file chips or running-tool counts yet.
    precondition(!current.blocks.contains { if case .files = $0 { true } else { false } })
    precondition(!current.blocks.contains { if case .tools = $0 { true } else { false } })
    guard case .question(_, "정책을 알려 주세요", _) = later.last else { fatalError("question last") }

    // A running attempt with no rows yet still appears.
    var fresh = TimelineModel()
    fresh.apply(
      page([], seq: 1, chapters: [
        chapter(4, role: "explore", name: "Explore", symbol: "magnifying_glass", started: 10)
      ], priorGap: true))
    let freshItems = build(fresh, lead: "orchestrator")
    guard case .gap = freshItems.first, case .branch(let waiting) = freshItems.last,
      waiting.state == .now
    else { fatalError("gap and running branch: \(freshItems)") }

    // A failure outside any attempt is a problem node, not a plain notice.
    var failing = TimelineModel()
    failing.apply(page([row(1, attempt: nil, kind: "error", text: "quota refresh required")], seq: 1))
    guard case .problem(_, "quota refresh required") = build(failing, lead: nil).first else {
      fatalError("problem node")
    }

    // Command output folds instead of reading as prose; only a task model change is
    // a model change, other handoff rows are quiet status lines.
    var steps = TimelineModel()
    steps.apply(
      page(
        [
          row(1, attempt: 5, kind: "output", text: "ok 3 tests\nok 4 tests\n"),
          row(2, attempt: 5, kind: "handoff", text: "완료 판단 수락 · 최종 상태 확인 대기"),
          row(3, attempt: 5, kind: "handoff", text: "Model updated",
            detail: "implementation: a → b. 시작 구성은 유지합니다.",
            payload: #"{"kind":"task_model_changed"}"#),
          row(4, attempt: 5, kind: "handoff", text: "작업 모델 변경"),
        ], seq: 4,
        chapters: [chapter(5, role: "implementation", name: "Implementation", symbol: "code", started: 10)]))
    let stepItems = build(steps, lead: "orchestrator")
    guard case .branch(let stepBranch) = stepItems.first else { fatalError("steps: \(stepItems)") }
    precondition(!stepBranch.blocks.contains { if case .prose = $0 { true } else { false } })
    precondition(stepBranch.blocks.contains { if case .output(_, let t, _) = $0 { t.hasPrefix("ok 3") } else { false } })
    precondition(stepBranch.blocks.contains { if case .status(_, let t) = $0 { t.hasPrefix("완료 판단") } else { false } })
    precondition(stepBranch.blocks.contains { if case .modelChange(_, let t) = $0 { t.contains("a → b") } else { false } })

    precondition(stepBranch.blocks.contains { if case .status(_, "작업 모델 변경") = $0 { true } else { false } })
    precondition(stepBranch.blocks.filter { if case .modelChange = $0 { true } else { false } }.count == 1)

    // Shared notes become a notes block; the host caption is never shown as prose.
    // A question counts as passed only when a Lead handoff references its ID.
    let notesJSON = #"""
      [{"id":11,"attempt_id":2,"role":"implementation","note":{"kind":"fact","text":"키 없이 다시 보냄",
        "references":["src/retry.ts:88"],"target":null}},
       {"id":12,"attempt_id":2,"role":"implementation","note":{"kind":"question",
        "text":"재시도 상한이 지켜지는지","references":null,"target":"verification"}},
       {"id":13,"attempt_id":2,"role":"implementation","note":{"kind":"question",
        "text":"버튼 문구를 바꿀지","references":null,"target":"orchestrator"}}]
      """#
    guard case .object(var noteRow) = row(
      3, attempt: 2, kind: "explanation", text: "공유 작업 노트 · 모델의 주장")
    else { fatalError() }
    noteRow["notes"] = fixtureJSON(notesJSON)
    let passOn = #"{"from":"orchestrator","to":"verification","reason":"질문 넘김","note_refs":[12]}"#
    var noted = TimelineModel()
    noted.apply(
      page(
        [
          row(2, attempt: 2, kind: "answer", text: "고쳤어요"), .object(noteRow),
          row(4, attempt: 3, role: "orchestrator", kind: "answer", text: "확인했어요"),
        ], seq: 4,
        chapters: [
          chapter(1, role: "orchestrator", name: "Lead", symbol: "compass", started: 100,
            ended: 200, reason: "continuing", handoff: handoff),
          chapter(2, role: "implementation", name: "Implementation", symbol: "code", started: 300,
            ended: 900, reason: "completed"),
          chapter(3, role: "orchestrator", name: "Lead", symbol: "compass", started: 1000,
            ended: 1100, reason: "continuing", handoff: passOn),
          chapter(4, role: "verification", name: "Verification", symbol: "shield_check",
            started: 1200),
        ]))
    let notedItems = build(noted, lead: "orchestrator")
    guard case .branch(let writer) = notedItems.first(where: {
      if case .branch(let b) = $0 { return b.attemptID == 2 } else { return false }
    }) else { fatalError("noted branch: \(notedItems)") }
    precondition(!writer.blocks.contains {
      if case .prose(_, let text, _, _, _) = $0 { text.hasPrefix("공유 작업 노트") } else { false }
    })
    precondition(writer.notes.map(\.id) == [11, 12, 13])
    precondition(writer.notes[0].references == ["src/retry.ts:88"] && writer.notes[0].target == nil)
    precondition(writer.notes[1].target == "Verification" && writer.notes[1].targetSymbol == .shieldCheck)
    precondition(writer.notes[1].passed && !writer.notes[2].passed)
    precondition(writer.notes[2].target == "Lead")
    guard case .lead(let router) = notedItems.first(where: {
      if case .lead(let l) = $0 { return l.attemptID == 3 } else { return false }
    }) else { fatalError("routing lead") }
    precondition(router.handoffNotes.map(\.text) == ["재시도 상한이 지켜지는지"])

    // Interleaved host rows merge back into the Lead without losing shared notes.
    guard case .object(var leadNoteRow) = row(
      6, attempt: 3, role: "orchestrator", kind: "explanation", text: "공유 작업 노트")
    else { fatalError() }
    leadNoteRow["notes"] = fixtureJSON(notesJSON)
    noted.apply(page([
      row(5, attempt: nil, kind: "notice", text: "실행 상태 확인"), .object(leadNoteRow),
    ], seq: 6))
    guard case .lead(let mergedRouter) = build(noted, lead: "orchestrator").first(where: {
      if case .lead(let l) = $0 { return l.attemptID == 3 } else { return false }
    }) else { fatalError("merged routing lead") }
    precondition(mergedRouter.handoffNotes.map(\.id) == [12])
    let mergedNotes = mergedRouter.blocks.flatMap { block -> [NoteLine] in
      if case .notes(_, let notes) = block { return notes }
      return []
    }
    precondition(mergedNotes.map(\.id) == [11, 12, 13])
    precondition(mergedNotes[1].target == "Verification"
      && mergedNotes[1].targetSymbol == .shieldCheck && mergedNotes[1].passed)

    // Durations format as minutes and seconds.
    precondition(Clock.format(134_000) == "2:14" && Clock.format(5_000) == "0:05")

    // A prose-only attempt cannot replace the Lead's final assessment. Failed
    // prose appears later under its original author, after the writer's rows.
    for succeeded in [false, true] {
      var conversation = TimelineModel()
      let author: Int64 = succeeded ? 2 : 1
      let authorModel = succeeded ? "writer" : "gpt-6-astra"
      conversation.apply(page([
        row(1, attempt: 1, role: "orchestrator", kind: "handoff", text: "결정 수락"),
        row(2, attempt: 2, role: "orchestrator", kind: "assignment", model: "writer"),
        row(3, attempt: author, role: "orchestrator", kind: "answer",
          text: "완료 원문", model: authorModel),
      ], seq: 3, chapters: [
        chapter(1, role: "orchestrator", name: "Lead", symbol: "compass", started: 100,
          ended: 200, reason: "completed",
          assessment: #"{"summary":"검증 완료","evidence":"실행 결과","limitations":["미확인 범위"]}"#),
        chapter(2, role: "orchestrator", name: "Lead", symbol: "compass", started: 300,
          ended: 400, reason: succeeded ? "completed" : "error", model: "writer",
          function: "__lead_conversation"),
      ]))
      let result = build(conversation, lead: "orchestrator", running: false)
      precondition(result.filter(\.isFinalLead).count == 1)
      guard case .lead(let final) = result.first,
        final.kind == .final, final.assessment?.summary == "검증 완료",
        final.assessment?.evidence == "실행 결과",
        final.assessment?.limitations == ["미확인 범위"]
      else { fatalError("conversation replaced structured completion: \(result)") }
      let answers = result.flatMap { item -> [TrunkBlock] in
        if case .lead(let lead) = item { return lead.blocks }
        return []
      }.compactMap { block -> String? in
        if case .prose(_, "완료 원문", _, _, let source) = block { return source?.model }
        return nil
      }
      precondition(answers == [authorModel])
    }
    // A question names its writer only when the task used a conversation model;
    // its text bytes are kept as given.
    for conversational in [false, true] {
      var questionTimeline = TimelineModel()
      questionTimeline.apply(page([
        row(1, attempt: 1, role: "orchestrator", kind: "waiting", text: " 질문 원문 \n"),
      ], seq: 1, chapters: conversational ? [
        chapter(2, role: "orchestrator", name: "Lead", symbol: "compass", started: 300,
          ended: 400, reason: "completed", model: "writer", function: "__lead_conversation"),
      ] : []))
      guard case .question(_, " 질문 원문 \n", let questionAuthor) = build(
        questionTimeline, lead: "orchestrator", question: " 질문 원문 \n").last,
        questionAuthor?.model == (conversational ? "gpt-6-astra" : nil)
      else { fatalError("question bytes or author changed") }
    }
    // Branch prose never carries a writer line; its header names the model.
    precondition(!writer.blocks.contains {
      if case .prose(_, _, _, _, let author) = $0 { author != nil } else { false }
    })
  }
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
      function: i == 1 ? "__lead_conversation" : nil,
      assessment: #"{"summary":"saved","evidence":"keep in history","limitations":[]}"#)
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
  precondition(history.chapters[1]?.assessment?.evidence == "keep in history")
}
