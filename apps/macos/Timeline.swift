import Foundation

struct EventRow: Identifiable, Equatable {
  let id: String
  var source: String
  var kind: String
  var text: String
  var detail: String
  var reference: TimelineReference?
  var attemptID: Int64? = nil
  // The provider model that wrote this row; nil for Sitta's own rows.
  var model: String? = nil
  var provider: String? = nil
  var payload: TimelinePayload? = nil
  // Shared work notes are model claims, kept apart from checks and assessments.
  var notes: [SharedWorkNote] = []
  // Observed stream boundaries; nil when the provider did not report them.
  var startedMs: Int64? = nil
  var endedMs: Int64? = nil
  var status: TimelineStream.Status?
  var partial = false
  var truncated = false
  var lastSequence: Int64 = 0
  var parts: [Int64: String] = [:]
  var bytes = 0
  var notice: String {
    let state: String =
      switch status {
      case .streaming: "Writing"
      case .complete: "Written"
      case .interrupted: "Interrupted"
      case nil: ""
      }
    return [
      partial ? "Earlier output missing" : "", truncated ? "Some output omitted" : "",
      state,
    ]
    .filter { !$0.isEmpty }.joined(separator: " · ")
  }
}

// Compact facts needed after a chapter scrolls out: role identity, ordering,
// repeated scopes and referenced questions. Full plans, assessments and output
// stay in the saved journal and are loaded again with history.
struct ChapterSummary: Equatable {
  let id: Int64
  let role: String
  let roleName: String?
  let roleSymbol: RoleSymbol?
  let scope: String?
  let started: Int64
  let ended: Bool
  let conversation: Bool
  let noteRefs: [Int64]
  init(_ chapter: AttemptChapter) {
    id = chapter.attempt_id
    role = chapter.source.role
    roleName = chapter.role_name
    roleSymbol = chapter.role_symbol
    scope = chapter.planned_work?.responsibility.scope
    started = chapter.started_ms
    ended = chapter.ended_ms != nil
    conversation = chapter.source.function == "__lead_conversation"
    noteRefs = chapter.handoff?.note_refs ?? []
  }
}

// Built once when chapter facts change, reused through text-only updates.
struct ChapterIndex {
  var first: [String: Int64] = [:]
  var lastWork: [String: Int64] = [:]
  var roles: [String: ChapterSummary] = [:]
  var next: [Int64: ChapterSummary] = [:]
  var redo: [Int64: Int] = [:]
  var passedNotes: Set<Int64> = []
  var hasConversation = false

  init(_ chapters: [ChapterSummary]) {
    struct Work: Hashable { let role: String; let scope: String }
    let ordered = chapters.sorted {
      $0.started == $1.started ? $0.id < $1.id : $0.started < $1.started
    }
    var counts: [Work: Int] = [:]
    var i = 0
    while i < ordered.count {
      var end = i + 1
      while end < ordered.count && ordered[end].started == ordered[i].started { end += 1 }
      for chapter in ordered[i..<end] {
        if first[chapter.role] == nil { first[chapter.role] = chapter.id }
        if roles[chapter.role] == nil
          || (roles[chapter.role]?.roleName == nil && chapter.roleName != nil)
        { roles[chapter.role] = chapter }
        if !chapter.conversation { lastWork[chapter.role] = chapter.id }
        hasConversation = hasConversation || chapter.conversation
        passedNotes.formUnion(chapter.noteRefs)
        if end < ordered.count { next[chapter.id] = ordered[end] }
        if let scope = chapter.scope {
          redo[chapter.id] = counts[Work(role: chapter.role, scope: scope), default: 0]
        }
      }
      // Equal timestamps are not earlier attempts.
      for chapter in ordered[i..<end] {
        if let scope = chapter.scope { counts[Work(role: chapter.role, scope: scope), default: 0] += 1 }
      }
      i = end
    }
  }
}

// Bound the native presentation, preserve stream identities and make omissions
// visible. Stored execution evidence remains available through References.
struct TimelineModel {
  private(set) var rows: [EventRow] = []
  private(set) var omitted = false
  // Chapter, check and receipt facts merge by identity across pages, never by position.
  private(set) var chapters: [Int64: AttemptChapter] = [:]
  private(set) var checks: [Int64: TimelineCheck] = [:]
  private(set) var messages: [Int64: MessageDelivery] = [:]
  private(set) var task: TimelineTask?
  private var chapterSummaries: [Int64: ChapterSummary] = [:]
  private var cachedChapterIndex: ChapterIndex?
  private(set) var changesRevision: UInt64 = 0

  mutating func chapterIndex() -> ChapterIndex {
    if let cachedChapterIndex { return cachedChapterIndex }
    let index = ChapterIndex(Array(chapterSummaries.values))
    cachedChapterIndex = index
    return index
  }
  private(set) var historyGap = false
  private var cursor: TimelineCursor?
  // The window keeps the latest rows; history the user scrolled back to stays.
  private var kept = 200
  static let blockBytes = 16_384

  mutating func apply(_ page: TimelinePage, combineStreams: Bool = true) {
    let next = page.cursor
    if let cursor, cursor.journal != next.journal || cursor.task_id != next.task_id { return }
    if let cursor, next.seq < cursor.seq { return }
    for chapter in page.chapters {
      let summary = ChapterSummary(chapter)
      if chapterSummaries[chapter.attempt_id] != summary {
        if summary.ended && chapterSummaries[chapter.attempt_id]?.ended != true {
          changesRevision &+= 1
        }
        chapterSummaries[chapter.attempt_id] = summary
        cachedChapterIndex = nil
      }
      chapters[chapter.attempt_id] = chapter
    }
    for check in page.checks {
      if checks[check.command_id] == nil || checks[check.command_id]?.ended_ms != check.ended_ms {
        changesRevision &+= 1
      }
      checks[check.command_id] = check
    }
    for message in page.messages { messages[message.message_id] = message }
    task = page.task
    if page.prior_history_unavailable { historyGap = true }
    // Saved history pruned before this point cannot load again.
    if let through = page.omitted_through {
      omitted = true
      historyGap = true
      rows.removeAll { $0.lastSequence <= through }
    }
    for entry in page.entries {
      let sequence = entry.seq
      if let cursor, sequence <= cursor.seq { continue }
      let source = entry.source
      let stream = combineStreams ? entry.stream : nil
      let key =
        stream.map {
          JSON.array([
            source.map { .integer($0.attempt_id) } ?? .null,
            .string($0.turn_id), .string($0.item_id), .string(entry.kind),
          ]).pretty
        } ?? "event-\(sequence)"
      let index: Int
      if let found = rows.firstIndex(where: { $0.id == key }) {
        index = found
      } else {
        index = rows.count
        rows.append(
          EventRow(
            id: key,
            source: source.map { "\($0.role) · \($0.model)" } ?? "Bremen",
            kind: entry.kind, text: "", detail: entry.detail,
            reference: entry.reference, attemptID: source?.attempt_id,
            model: source?.model, provider: source?.provider, payload: entry.payload,
            partial: stream.map { ![.start, .replace].contains($0.operation) } ?? false))
      }
      rows[index].lastSequence = sequence
      if let payload = entry.payload { rows[index].payload = payload }
      if let notes = entry.notes, !notes.isEmpty { rows[index].notes = notes }
      if let started = stream?.started_ms { rows[index].startedMs = started }
      if let ended = stream?.ended_ms { rows[index].endedMs = ended }
      guard let stream else {
        let (text, cut) = Self.clip(entry.text, to: Self.blockBytes)
        rows[index].text = text
        rows[index].truncated = cut || entry.truncated
        continue
      }
      let operation = stream.operation
      if operation == .replace {
        rows[index].parts = [:]
        rows[index].bytes = 0
        rows[index].partial = false
        rows[index].truncated = false
      }
      if operation == .append || operation == .replace {
        let part = Int64(stream.part)
        let separator = rows[index].parts[part] == nil && !rows[index].parts.isEmpty ? 2 : 0
        let available = Self.blockBytes - rows[index].bytes - separator
        if available >= 0 {
          let (text, cut) = Self.clip(entry.text, to: available)
          rows[index].parts[part, default: ""] += text
          rows[index].bytes += separator + text.utf8.count
          rows[index].truncated = rows[index].truncated || cut
        } else {
          rows[index].truncated = true
        }
      }
      rows[index].text = rows[index].parts.keys.sorted().map { rows[index].parts[$0]! }.joined(
        separator: "\n\n")
      rows[index].status = stream.status
      rows[index].truncated = rows[index].truncated || entry.truncated
    }
    if rows.count > kept {
      rows.removeFirst(rows.count - kept)
      omitted = true
    }
    if !page.has_more
      && (!page.capture_unfinished
        || ["Blocked", "Interrupted", "Completed"].contains(page.task.state))
    {
      for i in rows.indices where rows[i].status == .streaming { rows[i].status = .interrupted }
    }
    retainVisibleFacts()
    cursor = next
  }

  // An earlier page joins above the rows already shown. Its rows are built on
  // their own, so a stream split across the page edge keeps its later part.
  mutating func prepend(_ page: TimelinePage) {
    var older = TimelineModel()
    older.apply(page)
    for (id, summary) in older.chapterSummaries where chapterSummaries[id] == nil { chapterSummaries[id] = summary }
    for (id, chapter) in older.chapters where chapters[id] == nil { chapters[id] = chapter }
    for (id, check) in older.checks where checks[id] == nil { checks[id] = check }
    for (id, message) in older.messages where messages[id] == nil { messages[id] = message }
    cachedChapterIndex = nil
    let shown = Set(rows.map(\.id))
    rows = older.rows.filter { !shown.contains($0.id) } + rows
    kept = max(kept, rows.count)
    retainVisibleFacts()
  }

  private mutating func retainVisibleFacts() {
    var attempts = Set(rows.compactMap(\.attemptID))
    let commands = Set(rows.compactMap { $0.reference?.kind == .command ? $0.reference?.id : nil })
    let receipts = Set(rows.compactMap { $0.reference?.kind == .message ? $0.reference?.id : nil })
    for check in checks.values where commands.contains(check.command_id) || check.ended_ms == nil {
      if let attempt = check.after_attempt_id { attempts.insert(attempt) }
    }
    chapters = chapters.filter { attempts.contains($0.key) || $0.value.ended_ms == nil }
    checks = checks.filter {
      commands.contains($0.key) || $0.value.ended_ms == nil
        || $0.value.after_attempt_id.map(attempts.contains) == true
    }
    messages = messages.filter { receipts.contains($0.key) }
  }

  private static func clip(_ text: String, to limit: Int) -> (String, Bool) {
    let bytes = Array(text.utf8)
    guard bytes.count > limit else { return (text, false) }
    var end = limit
    while end > 0 && bytes[end] & 0xc0 == 0x80 { end -= 1 }
    return (String(decoding: bytes.prefix(end), as: UTF8.self), true)
  }
}
