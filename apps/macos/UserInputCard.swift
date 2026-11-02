import SwiftUI

// Codex's official item/tool/requestUserInput. Answers belong to this live
// request's draft and question IDs; no option is selected by the app.
struct UserInputCard: View {
  let detail: JSON
  let respond: (ElicitationDecision, JSON?) -> Void
  let enabled: Bool
  @Bindable var draft: ElicitationDraft

  private var questions: [JSON] { detail["params"]["questions"].items }
  private var complete: Bool {
    !questions.isEmpty && questions.allSatisfy { draft.values[$0["id"].text]?.answered == true }
  }
  private var content: JSON {
    var answers: [String: JSON] = [:]
    for question in questions {
      let id = question["id"].text
      switch draft.values[id] {
      case .text(let text), .choice(let text):
        answers[id] = .object(["answers": .array([.string(text)])])
      default: break
      }
    }
    return .object(["answers": .object(answers)])
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 16) {
      ForEach(Array(questions.enumerated()), id: \.offset) { _, question in
        let id = question["id"].text
        VStack(alignment: .leading, spacing: 10) {
          if !question["header"].text.isEmpty {
            Text(verbatim: question["header"].text).font(Typeface.text(12, .semibold)).foregroundStyle(Palette.fog)
          }
          Text(verbatim: question["question"].text).font(Typeface.text(14, .medium))
            .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
          ForEach(Array(question["options"].items.enumerated()), id: \.offset) { index, option in
            let label = option["label"].text
            Button { draft.values[id] = .choice(label) } label: {
              HStack(alignment: .firstTextBaseline, spacing: 10) {
                Text(String(index + 1)).font(Typeface.mono(11)).foregroundStyle(Palette.fog)
                Text(verbatim: label).font(Typeface.text(13))
                Text(verbatim: option["description"].text).font(Typeface.text(12)).foregroundStyle(Palette.fog)
                Spacer(minLength: 0)
                if draft.values[id] == .choice(label) { Image(systemName: "checkmark") }
              }
              .padding(8).frame(maxWidth: .infinity, alignment: .leading)
              .background(RoundedRectangle(cornerRadius: 7).fill(draft.values[id] == .choice(label) ? Palette.soft : Palette.sheet))
            }.buttonStyle(.tactile(.row))
          }
          if question["isOther"].flag || question["options"].items.isEmpty {
            let text = Binding<String>(get: {
              if case .text(let value) = draft.values[id] { return value }; return ""
            }, set: { draft.values[id] = .text($0) })
            if question["isSecret"].flag {
              SecureField("Type your answer", text: text).textFieldStyle(.roundedBorder)
            } else {
              TextField("Type your answer", text: text).textFieldStyle(.roundedBorder)
            }
          }
        }
      }
      HStack {
        Button("Skip") { respond(.decline, nil) }.buttonStyle(CardButton(primary: false))
        Spacer()
        Button("Answer") { respond(.accept, content) }.buttonStyle(CardButton(primary: true)).disabled(!complete)
      }
    }
    .foregroundStyle(Palette.ink).disabled(!enabled)
  }
}
