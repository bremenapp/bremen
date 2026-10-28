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

@Observable final class TrunkRowState {
  var expanded: Bool?
  var opened: Set<String> = []
  var questionDraft = ""
  var selectedChoice: Int?
  @ObservationIgnored private var choiceOptions: [QuestionOption] = []
  var arrivalConsumed = false

  func receiveChoices(_ options: [QuestionOption]) {
    // A role runs while the Lead's choices are temporarily absent.
    guard !options.isEmpty else { return }
    if !choiceOptions.isEmpty && choiceOptions != options { selectedChoice = nil }
    choiceOptions = options
  }
}

// One task's received display items and view choices. No event assembly, chapter
// projection, retention window or interpretation of provider text lives here.
@Observable final class ThreadStore {
  enum Delivery { case open, changes, earlier }
  private(set) var entries: [String: TrunkEntry] = [:]
  private(set) var order: [String] = []
  private(set) var headRevision: UInt64 = 0
  private(set) var total = 0
  private(set) var hasEarlier = false
  private(set) var opened = false
  private(set) var changesRevision: UInt64 = 0
  @ObservationIgnored private var states: [String: TrunkRowState] = [:]
  // Only the most recently hidden question can resume after a role answer.
  @ObservationIgnored private var hiddenQuestion: (id: String, state: TrunkRowState)?
  @ObservationIgnored private var seen: Set<String> = []
  @ObservationIgnored private let parseMarkdown: (String, Bool) -> ParsedMarkdown
  init(questionDrafts: [String: String] = [:],
       parseMarkdown: @escaping (String, Bool) -> ParsedMarkdown = { ParsedMarkdown($0, keepLines: $1) }) {
    self.parseMarkdown = parseMarkdown
    for (id, text) in questionDrafts { row(id).questionDraft = text }
  }
  @ObservationIgnored private var deleted: [String: UInt64] = [:]
  @ObservationIgnored private var metadataRevision: UInt64 = 0

  var items: [TrunkEntry] { order.compactMap { entries[$0] } }
  var firstOrdinal: Int64? { order.first.flatMap { entries[$0]?.ordinal } }
  // Keep text from earlier pages too; changing tasks discards the received rows.
  var questionDrafts: [String: String] {
    states.compactMapValues { $0.questionDraft.isEmpty ? nil : $0.questionDraft }
  }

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
      if let old = entries.removeValue(forKey: id) {
        reordered = true
        if case .question = old.value {
          hiddenQuestion = states[id].flatMap { $0.selectedChoice == nil ? nil : (id, $0) }
        }
      }
      states[id] = nil
    }
    for item in batch.items {
      if deleted[item.id].map({ $0 >= item.revision }) == true { continue }
      let previous = entries[item.id]
      if let previous, previous.revision >= item.revision { continue }
      if case .question = item.value {
        if let hiddenQuestion, hiddenQuestion.id == item.id { states[item.id] = hiddenQuestion.state }
        hiddenQuestion = nil
      }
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

  private static func entry(_ item: ThreadItem, previous old: TrunkEntry?, arrival: UInt64, parse: (String, Bool) -> ParsedMarkdown) -> TrunkEntry {
    let value = item.value
    var markdown: [String: ParsedMarkdown] = [:]
    let blocks: [TrunkBlock]
    switch value {
    case .lead(let lead): blocks = lead.blocks.steps
    case .branch(let branch): blocks = branch.blocks.steps + branch.replyAttempts.flatMap { $0.blocks.steps }
    default: blocks = []
    }
    for case .prose(_, let text, let streaming, _, _) in blocks {
      let live: Bool
      switch value {
      case .lead(let lead): live = lead.live
      case .branch(let branch): live = branch.state == .now || branch.replyAttempts.contains { $0.state == .now }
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

// How the thread keeps its place. Rows are laid out eagerly, so the heights are
// real and there are no estimates to correct.
enum ThreadScroll {
  struct Frame: Equatable {
    var offset: CGFloat = 0
    var content: CGFloat = 0
    var container: CGFloat = 0
  }
  enum Move: Equatable { case end }
  // The first previously loaded row keeps its screen position when history
  // joins above it, even if a disclosure changes height in the same layout.
  struct Anchor {
    let id: String
    let row: CGFloat
    var offset: CGFloat
    private(set) var measuredChange = false
    private var observed: CGFloat
    private var pending: CGFloat?
    init(id: String, row: CGFloat, offset: CGFloat) {
      self.id = id; self.row = row; self.offset = offset; observed = offset
    }
    mutating func observe(offset new: CGFloat, scrolling: Bool) {
      if let pending {
        // Layout can report its new height before the requested offset lands.
        guard abs(new - observed) >= 0.5 else { return }
        // The first moved frame may include a user gesture as well as our move.
        if scrolling { offset += new - pending }
        self.pending = nil
      } else if scrolling {
        offset += new - observed
      }
      observed = new
    }
    mutating func target(row new: CGFloat) -> CGFloat {
      measuredChange = true
      let target = max(0, offset + new - row)
      pending = abs(target - observed) < 0.5 ? nil : target
      return target
    }
    mutating func rebase(offset new: CGFloat) {
      offset += new - (pending ?? observed)
      pending = abs(new - observed) < 0.5 ? nil : new
    }
  }
  // Scrolling up within this distance of the start asks for the page before it.
  static let nearStart: CGFloat = 300
  static func atEnd(_ frame: Frame) -> Bool { frame.offset + frame.container >= frame.content - 2 }

  // How many of the received items to lay out: the latest page, and more as the
  // reader scrolls back. Rows read back are dropped again once the reader returns
  // to the end, so a long history costs layout only while it is being read.
  struct Window {
    // Product decision: a task opens on its latest 40 items, and each page adds 40.
    static let page = 40
    private(set) var count = page
    // What filling a window shorter than the screen needed; never dropped.
    private var kept = page
    // Shows one more page. False when every received item is already shown and
    // the host has to send the page before them.
    mutating func reveal(received: Int, automatically: Bool) -> Bool {
      let local = received > count
      count = min(received, count) + Self.page
      if automatically { kept = count }
      return local
    }
    // Back at the end: lay out only what was kept. True when rows were dropped.
    mutating func settle() -> Bool {
      guard count > kept else { return false }
      count = kept
      return true
    }
  }

  // The thread follows its end until the reader scrolls away from it or opens
  // part of a row, and again once they scroll back or ask for the end. New rows
  // and a resized window never decide that.
  struct Follow {
    var following = true
    private var last: Frame?
    // A move to the end that has not landed yet: SwiftUI can apply it against
    // the previous content height first.
    private var settling = false
    private var held = false
    // The last frame left nothing to move: the view is where it belongs.
    private(set) var settled = false
    // The reader opened or closed part of a row: it grows or shrinks below
    // what they clicked, and the view stays where it is.
    mutating func hold() {
      following = false
      settling = false
      held = true
    }
    // The reader asked for the end: the move counts as landing until the view
    // reaches it, so rows that arrive meanwhile are followed too.
    mutating func jump() {
      following = true
      settling = true
      held = false
    }
    // `scrolling`: the reader is dragging or the view is coasting from their gesture.
    mutating func update(_ new: Frame, scrolling: Bool) -> Move? {
      let old = last ?? new
      last = new
      settled = false
      guard new.content != old.content || new.container != old.container else {
        if scrolling {
          following = ThreadScroll.atEnd(new)
          held = !following
          settling = false
          return nil
        }
        // The view moved without the reader: a move still landing, or an assistive app.
        if settling && !ThreadScroll.atEnd(new) { return .end }
        if !settling && !held { following = ThreadScroll.atEnd(new) }
        settling = false
        settled = true
        return nil
      }
      if scrolling {
        following = ThreadScroll.atEnd(new)
        held = !following
        settling = false
      } else {
        settling = following && !ThreadScroll.atEnd(new)
        if settling { return .end }
      }
      // Rows changed below a reader further back; the view stays where it is.
      settled = true
      return nil
    }
  }
}
