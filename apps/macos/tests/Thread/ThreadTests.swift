import Foundation
@testable import DesktopUI

private func item(_ ordinal: Int64, revision: UInt64, id: String? = nil, text: String = "Saved") -> ThreadItem {
  let id = id ?? "item-\(ordinal)"
  return ThreadItem(id: id, ordinal: ordinal, revision: revision,
    value: .notice(id: id, text: text), summary_text: nil)
}
private func batch(_ items: [ThreadItem], head: UInt64, deleted: [String] = [], earlier: Bool? = nil,
  total: Int = 20) -> ThreadBatch {
  ThreadBatch(items: items, deleted: deleted, total: total, head_revision: head,
    has_earlier: earlier, queued: [], changes_revision: 0)
}

@main struct ThreadTests {
  static func main() throws {
    checkMarkdownTables()
    try RoleQuestionTests.run()
    let store = ThreadStore()
    store.apply(batch([item(9, revision: 9), item(10, revision: 10)], head: 10, earlier: true), as: .open)
    precondition(store.order == ["item-9", "item-10"] && store.headRevision == 10)
    precondition(store.items.allSatisfy { $0.firstRevision == 0 })
    store.apply(batch([item(9, revision: 11, text: "Updated"), item(11, revision: 11)], head: 11), as: .changes)
    precondition(store.entries["item-9"]?.value == .notice(id: "item-9", text: "Updated"))
    precondition(store.entries["item-9"]?.firstRevision == 0 && store.entries["item-11"]?.firstRevision == 11)
    store.apply(batch([item(7, revision: 7), item(8, revision: 12), item(9, revision: 9)], head: 12, earlier: true), as: .earlier)
    precondition(store.order == ["item-7", "item-8", "item-9", "item-10", "item-11"])
    precondition(store.headRevision == 11, "An earlier page must not consume unseen changes at revision 12")
    precondition(store.entries["item-9"]?.revision == 11 && store.entries["item-8"]?.firstRevision == 0)
    store.apply(batch([], head: 13, deleted: ["item-9"]), as: .changes)
    store.apply(batch([item(9, revision: 12)], head: 12, earlier: true), as: .earlier)
    precondition(store.entries["item-9"] == nil, "A delayed earlier page cannot resurrect a deleted item")
    store.apply(batch([item(15, revision: 10)], head: 10), as: .changes)
    precondition(store.entries["item-15"] == nil && store.headRevision == 13)

    let expanding = ThreadStore()
    expanding.apply(batch([item(9, revision: 9), item(10, revision: 10)], head: 10, earlier: true, total: 3), as: .open)
    expanding.apply(batch([item(7, revision: 7), item(8, revision: 8)], head: 12, earlier: true, total: 6), as: .earlier)
    precondition(expanding.hasEarlier && expanding.total == 6 && expanding.headRevision == 10)
    expanding.apply(batch([], head: 11, total: 3), as: .changes)
    precondition(expanding.hasEarlier && expanding.total == 6, "A delta older than the page cannot shrink its known total")

    let state = store.row("item-10")
    state.questionDraft = "Which files?"
    state.expanded = true; state.opened = ["work", "instructions"]
    state.selectedChoice = 2; state.arrivalConsumed = true
    store.apply(batch([item(10, revision: 14, text: "More")], head: 14), as: .changes)
    precondition(store.row("item-10") === state && state.expanded == true && state.opened == ["work", "instructions"])
    precondition(state.questionDraft == "Which files?")
    precondition(state.selectedChoice == 2 && state.arrivalConsumed)
    store.apply(batch([], head: 15, deleted: ["item-10"]), as: .changes)
    precondition(store.row("item-10") !== state, "Deletion clears question selection and row choices")

    var parses = 0
    let markdown = ThreadStore(parseMarkdown: { text, keepLines in
      parses += 1
      return ParsedMarkdown(text, keepLines: keepLines)
    })
    func prose(_ revision: UInt64, _ text: String) -> ThreadItem {
      ThreadItem(id: "lead-1", ordinal: 1, revision: revision,
        value: .lead(TrunkLead(attemptID: 1, kind: .final, startedMs: 1, endedMs: 2,
          blocks: [.prose(id: "prose", text: text, streaming: false, interrupted: false)], live: false)),
        summary_text: nil)
    }
    markdown.apply(batch([prose(1, "**Report**")], head: 1), as: .open)
    precondition(parses == 1)
    markdown.apply(batch([prose(1, "Ignored same revision")], head: 1), as: .changes)
    precondition(parses == 1 && markdown.items[0].markdown["**Report**"] != nil)
    markdown.apply(batch([prose(2, "**Report**")], head: 2), as: .changes)
    precondition(parses == 1, "An unchanged body reuses its markdown after metadata changes")
    markdown.apply(batch([prose(3, "**Revised report**")], head: 3), as: .changes)
    precondition(parses == 2 && markdown.items[0].markdown.count == 1)

    var questionParses: [Bool] = []
    let questions = ThreadStore(parseMarkdown: { text, keepLines in
      questionParses.append(keepLines)
      return ParsedMarkdown(text, keepLines: keepLines)
    })
    func question(_ revision: UInt64, _ text: String) -> ThreadItem {
      ThreadItem(id: "question", ordinal: .max, revision: revision,
        value: .question(id: "question", text: text), summary_text: nil)
    }
    questions.apply(batch([question(1, "Which option?")], head: 1), as: .open)
    precondition(questionParses.isEmpty, "Short question headings do not need markdown")
    let longQuestion = String(repeating: "A paragraph with **emphasis** and a [link](https://example.com).\n\n", count: 3)
    questions.apply(batch([question(2, longQuestion)], head: 2), as: .changes)
    precondition(questionParses == [false] && questions.items[0].markdown[longQuestion] != nil,
      "Long questions retain paragraph markdown, parsed when received")
    questions.apply(batch([question(2, "Ignored same revision")], head: 2), as: .changes)
    questions.apply(batch([question(3, longQuestion)], head: 3), as: .changes)
    precondition(questionParses == [false], "Unchanged questions reuse parsed markdown across revisions")

    // A 500-point window over a thread that grows.
    func frame(_ offset: CGFloat, _ content: CGFloat, _ container: CGFloat = 500) -> ThreadScroll.Frame {
      ThreadScroll.Frame(offset: offset, content: content, container: container)
    }
    var follow = ThreadScroll.Follow()
    precondition(follow.update(frame(0, 0), scrolling: false) == nil)
    precondition(follow.update(frame(0, 3000), scrolling: false) == .end, "Opening a thread lands at its end")
    precondition(follow.update(frame(2300, 3000), scrolling: false) == .end && !follow.settled,
      "A move that lands short of the end is repeated")
    precondition(follow.update(frame(2500, 3000), scrolling: false) == nil && follow.following && follow.settled,
      "The opened thread is in place once a move lands with nothing more to do")
    precondition(follow.update(frame(2400, 3080), scrolling: false) == .end && !follow.settled,
      "Rows that arrive while an animation holds the view back still follow")
    precondition(follow.update(frame(2580, 3080, 400), scrolling: false) == .end, "A shorter window keeps the end in view")
    precondition(follow.update(frame(1200, 3080, 400), scrolling: true) == nil && !follow.following,
      "Scrolling away from the end stops following")
    precondition(follow.update(frame(1200, 3200, 400), scrolling: false) == nil && follow.settled,
      "A reader further back is not moved by new rows")
    var anchor = ThreadScroll.Anchor(id: "first", row: 0, offset: 1200)
    precondition(anchor.target(row: 900) == 2100,
      "An earlier page keeps the original row at the same screen position")
    precondition(anchor.target(row: 944) == 2144,
      "A loader is measured from the original row, before a scroll correction lands")
    anchor.observe(offset: 2144, scrolling: true)
    anchor.observe(offset: 2000, scrolling: true)
    precondition(anchor.target(row: 1000) == 2056,
      "A reader scrolling while a page loads keeps their new position when it arrives")
    var combined = ThreadScroll.Anchor(id: "first", row: 0, offset: 1200)
    precondition(combined.target(row: 44) == 1244)
    combined.observe(offset: 1200, scrolling: false)
    combined.observe(offset: 1254, scrolling: true)
    combined.observe(offset: 1354, scrolling: true)
    precondition(combined.target(row: 900) == 2210,
      "A gesture combined with the loader correction is retained in the next page")
    var resized = ThreadScroll.Anchor(id: "first", row: 0, offset: 250)
    precondition(resized.target(row: 44) == 294)
    resized.observe(offset: 294, scrolling: false)
    resized.rebase(offset: 94)
    resized.observe(offset: 94, scrolling: false)
    precondition(resized.target(row: 900) == 950,
      "Resizing while loading removes the same reserved gap from the page anchor")
    var earlyResize = ThreadScroll.Anchor(id: "first", row: 0, offset: 250)
    _ = earlyResize.target(row: 44)
    earlyResize.rebase(offset: 50)
    earlyResize.observe(offset: 50, scrolling: false)
    precondition(earlyResize.target(row: 900) == 906,
      "A resize that replaces a pending loader move rebases from its projected row position")
    precondition(follow.update(frame(3700, 4100, 400), scrolling: true) == nil && follow.following,
      "Scrolling back to the end follows again")
    precondition(follow.update(frame(1000, 4100, 400), scrolling: false) == nil && !follow.following,
      "An assistive app moving the view away from the end stops following")
    follow.jump()
    precondition(follow.update(frame(1000, 4180, 400), scrolling: false) == .end,
      "Rows that arrive before a jump to the end lands are followed")
    precondition(follow.update(frame(3780, 4180, 400), scrolling: false) == nil && follow.following && follow.settled,
      "The jump lands at the end and keeps following")
    follow.hold()
    precondition(follow.update(frame(3780, 4420, 400), scrolling: false) == nil && !follow.following,
      "A row opened at the end grows below it and the view stays where it is")
    precondition(follow.update(frame(3780, 4420, 400), scrolling: false) == nil && !follow.following,
      "The view stays once the row is open")
    var short = ThreadScroll.Follow()
    _ = short.update(frame(0, 300), scrolling: false)
    short.hold()
    _ = short.update(frame(0, 360), scrolling: false)
    precondition(short.update(frame(0, 360), scrolling: false) == nil && !short.following,
      "Fitting the window does not release the position held for a disclosure")
    precondition(short.update(frame(0, 360), scrolling: true) == nil && short.following,
      "An explicit scroll back to the end resumes following")
    var reserved = ThreadScroll.Anchor(id: "first", row: 0, offset: 400)
    precondition(reserved.target(row: 200) == 600,
      "Prepending 200 points preserves the row even when reserved space absorbs the growth or a disclosure shrinks elsewhere")

    let memory = ScrollMemory()
    memory.frame = frame(400, 1600, 600)
    memory.natural = 1600
    memory.hold()
    memory.natural = 500
    precondition(!memory.atEnd(frame(400, 1000, 600)),
      "The reserved space after a collapse does not count as the latest content")
    memory.heldOffset = 380
    precondition(!memory.atEnd(frame(380, 980, 600)),
      "Scrolling up through reserved space does not resume following")
    memory.natural = 980
    precondition(memory.atEnd(frame(380, 980, 600)),
      "Reaching the actual content end allows following to resume")

    var window = ThreadScroll.Window()
    precondition(window.count == 40)
    precondition(!window.reveal(received: 40, automatically: false) && window.count == 80,
      "With every received item shown, reading back asks the host for the page before")
    precondition(window.reveal(received: 200, automatically: false) && window.count == 120,
      "Items already received are shown without another request")
    precondition(window.settle() && window.count == 40, "Back at the end, rows read back are dropped")
    precondition(!window.settle(), "The latest page is never dropped")
    _ = window.reveal(received: 40, automatically: true)
    precondition(!window.settle() && window.count == 80, "Rows that fill a short window stay")
  }
}

private func checkMarkdownTables() {
  let parsed = ParsedMarkdown("""
    | 이름 | 값 | 비고 |
    | :-- | :-: | --: |
    | 한글 | **굵게** | `a\\|b` |
    | 짧은 행 |
    | 셋 | 이상 | 값 | 제외 |
    > 표 밖 인용
    """)
  precondition(parsed.blocks == [
    .table(["이름", "값", "비고"], [.leading, .center, .trailing], [
      ["한글", "**굵게**", "`a|b`"], ["짧은 행", "", ""], ["셋", "이상", "값"]]),
    .quote("표 밖 인용")
  ])
  precondition(String(parsed.inline["`a|b`"]!.characters) == "a|b")
  precondition(ParsedMarkdown("| a | b |\n| -- |\n| c | d |").blocks.count == 1)
  precondition(ParsedMarkdown("```\n| a | b |\n| -- | -- |\n``` ").blocks == [.code("| a | b |\n| -- | -- |")])
  precondition(ParsedMarkdown("a | b\n- | -\nplain\n\nafter").blocks == [
    .table(["a", "b"], [.leading, .leading], [["plain", ""]]), .paragraph("after")])
}
