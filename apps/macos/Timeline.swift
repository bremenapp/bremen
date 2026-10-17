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
  private(set) var historyGap = false
  private var cursor: TimelineCursor?
  static let blockBytes = 16_384

  mutating func apply(_ page: TimelinePage, combineStreams: Bool = true) {
    let next = page.cursor
    if let cursor, cursor.journal != next.journal || cursor.task_id != next.task_id { return }
    if let cursor, next.seq < cursor.seq { return }
    for chapter in page.chapters { chapters[chapter.attempt_id] = chapter }
    for check in page.checks { checks[check.command_id] = check }
    for message in page.messages { messages[message.message_id] = message }
    task = page.task
    if page.prior_history_unavailable { historyGap = true }
    if let through = page.omitted_through {
      omitted = true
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
            source: source.map { "\($0.role) · \($0.model)" } ?? "Sitta",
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
    if rows.count > 200 {
      rows.removeFirst(rows.count - 200)
      omitted = true
    }
    if omitted { historyGap = true }
    if !page.has_more
      && (!page.capture_unfinished
        || ["Blocked", "Interrupted", "Completed"].contains(page.task.state))
    {
      for i in rows.indices where rows[i].status == .streaming { rows[i].status = .interrupted }
    }
    cursor = next
  }

  private static func clip(_ text: String, to limit: Int) -> (String, Bool) {
    let bytes = Array(text.utf8)
    guard bytes.count > limit else { return (text, false) }
    var end = limit
    while end > 0 && bytes[end] & 0xc0 == 0x80 { end -= 1 }
    return (String(decoding: bytes.prefix(end), as: UTF8.self), true)
  }
}
