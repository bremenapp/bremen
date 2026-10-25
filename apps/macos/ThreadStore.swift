import Foundation
import Observation

struct TrunkEntry: Identifiable, Equatable {
  let id: String
  let ordinal: Int64
  let value: TrunkItem
  let revision: UInt64
  // Zero for opening/earlier pages; a newly seen live ID keeps its first revision.
  let firstRevision: UInt64
  let markdown: [String: ParsedMarkdown]
  let summary: AttributedString?
  let summaryText: String?
  var render = ThreadRender()
  static func == (lhs: Self, rhs: Self) -> Bool { lhs.id == rhs.id && lhs.revision == rhs.revision }
}

@MainActor @Observable final class TrunkRowState {
  var expanded: Bool?
  var opened: Set<String> = []
  var instructionOpen = false
  var selectedChoice: Int?
  var arrivalConsumed = false
}

// One task's received display items and view choices. No event assembly, chapter
// projection, retention window or interpretation of provider text lives here.
@MainActor @Observable final class ThreadStore {
  enum Delivery { case open, changes, earlier }
  private(set) var entries: [String: TrunkEntry] = [:]
  private(set) var order: [String] = []
  private(set) var headRevision: UInt64 = 0
  private(set) var total = 0
  private(set) var hasEarlier = false
  private(set) var opened = false
  private(set) var changesRevision: UInt64 = 0
  @ObservationIgnored private var states: [String: TrunkRowState] = [:]
  @ObservationIgnored private var seen: Set<String> = []
  @ObservationIgnored private let parseMarkdown: (String, Bool) -> ParsedMarkdown
  init(parseMarkdown: @escaping (String, Bool) -> ParsedMarkdown = { ParsedMarkdown($0, keepLines: $1) }) {
    self.parseMarkdown = parseMarkdown
  }
  @ObservationIgnored private var deleted: [String: UInt64] = [:]
  @ObservationIgnored private var metadataRevision: UInt64 = 0

  var items: [TrunkEntry] { order.compactMap { entries[$0] } }
  var firstOrdinal: Int64? { order.first.flatMap { entries[$0]?.ordinal } }

  func row(_ id: String) -> TrunkRowState {
    if let value = states[id] { return value }
    let value = TrunkRowState()
    states[id] = value
    return value
  }

  func apply(_ batch: ThreadBatch, as delivery: Delivery) {
    if delivery == .changes && batch.head_revision < headRevision { return }
    if delivery == .open {
      entries = [:]; order = []; deleted = [:]; metadataRevision = 0
      // Reattaching the same task retains explicit choices for surviving IDs.
      seen.formUnion(batch.items.map(\.id))
    }
    var reordered = false
    for id in batch.deleted {
      guard entries[id].map({ $0.revision <= batch.head_revision }) ?? true else { continue }
      deleted[id] = max(deleted[id, default: 0], batch.head_revision)
      if entries.removeValue(forKey: id) != nil { reordered = true }
      states[id] = nil
    }
    for item in batch.items {
      if deleted[item.id].map({ $0 >= item.revision }) == true { continue }
      let previous = entries[item.id]
      if let previous, previous.revision >= item.revision { continue }
      let arrival = delivery == .changes && !seen.contains(item.id) ? item.revision : 0
      seen.insert(item.id)
      entries[item.id] = Self.entry(item, previous: previous, arrival: arrival, parse: parseMarkdown)
      if previous?.ordinal != item.ordinal { reordered = true }
    }
    if reordered {
      order = entries.values.sorted { $0.ordinal == $1.ordinal ? $0.id < $1.id : $0.ordinal < $1.ordinal }.map(\.id)
    }
    if delivery != .earlier { headRevision = batch.head_revision }
    if batch.head_revision >= metadataRevision {
      total = batch.total
      changesRevision = batch.changes_revision
      metadataRevision = batch.head_revision
    }
    // An earlier page may have a newer head than the last delta. Consuming that
    // head here would skip updates outside the page on the next poll.
    if let earlier = batch.has_earlier { hasEarlier = earlier }
    if entries.count >= total { hasEarlier = false }
    opened = true
  }

  static func followsNewItem(position: String?, previousLast: String?) -> Bool {
    previousLast != nil && position == previousLast
  }
  private static func entry(_ item: ThreadItem, previous old: TrunkEntry?, arrival: UInt64, parse: (String, Bool) -> ParsedMarkdown) -> TrunkEntry {
    let value = item.value
    var markdown: [String: ParsedMarkdown] = [:]
    let blocks: [TrunkBlock]
    switch value {
    case .lead(let lead): blocks = lead.blocks.steps
    case .branch(let branch): blocks = branch.blocks.steps
    default: blocks = []
    }
    for case .prose(_, let text, let streaming, _, _) in blocks {
      let live: Bool
      switch value {
      case .lead(let lead): live = lead.live
      case .branch(let branch): live = branch.state == .now
      default: live = false
      }
      let shown = streaming && live ? text + " ▍" : text
      markdown[shown] = markdown[shown] ?? old?.markdown[shown] ?? parse(shown, true)
    }
    if case .question(_, let text, _) = value, text.count > TrunkItem.questionHeadingLength {
      markdown[text] = old?.markdown[text] ?? parse(text, false)
    }
    var summary: AttributedString?
    var summaryText: String?
    if let text = item.summary_text {
      summaryText = text
      if old?.summaryText == text { summary = old?.summary }
      else { summary = markdown[text]?.inline[text] ?? ParsedMarkdown.inline(text) }
    }
    return TrunkEntry(id: item.id, ordinal: item.ordinal, value: value, revision: item.revision, firstRevision: old?.firstRevision ?? arrival,
      markdown: markdown, summary: summary, summaryText: summaryText, render: item.render)
  }
}
