import SwiftUI

// Modal cards and segmented choices drawn in the canvas style (board 13)
// instead of the system dialogs and segmented control.

// One modal card at a time, drawn over the whole window by the root view.
// Any screen presents through the environment, so a card is never clipped to
// the panel that asked for it.
@MainActor
final class ModalCenter: ObservableObject {
  @Published fileprivate var card: AnyView?

  func present<Card: View>(@ViewBuilder _ card: () -> Card) { self.card = AnyView(card()) }
  func dismiss() { card = nil }

  // A yes/no question. A destructive action gets the red button.
  func confirm(
    title: String, message: String, action: String, destructive: Bool = true,
    perform: @escaping () -> Void
  ) {
    present {
      DialogCard(title: title, message: message) {
        Button("취소") { self.dismiss() }
          .buttonStyle(DialogButton(kind: .secondary)).keyboardShortcut(.cancelAction)
        Button(action) {
          self.dismiss()
          perform()
        }
        .buttonStyle(DialogButton(kind: destructive ? .destructive : .primary))
        .keyboardShortcut(.defaultAction)
      }
    }
  }
}

extension View {
  // Hosts the window's modal card over a dimmed backdrop. Clicking the
  // backdrop or pressing Escape dismisses it.
  func modalHost(_ center: ModalCenter) -> some View {
    modifier(ModalHost(center: center)).environmentObject(center)
  }
}

private struct ModalHost: ViewModifier {
  @ObservedObject var center: ModalCenter
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  func body(content: Content) -> some View {
    content.overlay {
      ZStack {
        if let card = center.card {
          Color.black.opacity(0.18).ignoresSafeArea()
            .onTapGesture { center.dismiss() }
            .transition(.opacity)
          card
            .background(RoundedRectangle(cornerRadius: 12).fill(Palette.sheet))
            .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Palette.rule))
            .shadow(color: .black.opacity(0.16), radius: 20, y: 12)
            .transition(.scale(scale: 0.96).combined(with: .opacity))
            .onExitCommand { center.dismiss() }
            .accessibilityAddTraits(.isModal)
        }
      }
      .animation(reduceMotion ? nil : Motion.spring, value: center.card != nil)
    }
  }
}

// The canvas dialog: the nuthatch badge, a question, what happens, and buttons.
struct DialogCard<Buttons: View, Extra: View>: View {
  let title: String
  let message: String
  @ViewBuilder var extra: Extra
  @ViewBuilder var buttons: Buttons

  init(
    title: String, message: String, @ViewBuilder extra: () -> Extra = { EmptyView() },
    @ViewBuilder buttons: () -> Buttons
  ) {
    self.title = title
    self.message = message
    self.extra = extra()
    self.buttons = buttons()
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 10) {
      RoundedRectangle(cornerRadius: 8).fill(Palette.black).frame(width: 32, height: 32)
        .overlay(Mascot(size: 22)).accessibilityHidden(true)
      Text(title).font(Typeface.text(14, .bold)).foregroundStyle(Palette.black)
        .fixedSize(horizontal: false, vertical: true)
      Text(message).font(Typeface.text(12.5)).foregroundStyle(Palette.ink).lineSpacing(2)
        .fixedSize(horizontal: false, vertical: true)
      extra
      HStack(spacing: 8) {
        Spacer()
        buttons
      }
      .padding(.top, 6)
    }
    .padding(18)
    .frame(width: 380, alignment: .leading)
  }
}

struct DialogButton: ButtonStyle {
  enum Kind { case primary, secondary, destructive }
  let kind: Kind
  @Environment(\.isEnabled) private var enabled
  func makeBody(configuration: Configuration) -> some View {
    configuration.label
      .font(Typeface.text(12.5, .semibold))
      .foregroundStyle(kind == .secondary ? Palette.black : Color.white)
      .padding(.horizontal, 12).frame(height: 30)
      .background(RoundedRectangle(cornerRadius: 7).fill(fill))
      .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(kind == .secondary ? Palette.rule : .clear))
      .opacity(enabled ? (configuration.isPressed ? 0.8 : 1) : 0.4)
      .scaleEffect(configuration.isPressed ? 0.97 : 1)
      .animation(.easeOut(duration: Motion.quick), value: configuration.isPressed)
  }
  private var fill: Color {
    switch kind {
    case .primary: Palette.black
    case .secondary: Palette.sheet
    case .destructive: Palette.red
    }
  }
}

// Two or three choices with a pill that slides to the selected one.
struct SlidingSegments<Value: Hashable>: View {
  let options: [(value: Value, title: String)]
  @Binding var selection: Value
  @Namespace private var pill
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  var body: some View {
    HStack(spacing: 0) {
      ForEach(Array(options.enumerated()), id: \.offset) { _, option in
        let on = option.value == selection
        Button {
          selection = option.value
        } label: {
          Text(option.title).font(Typeface.text(12, on ? .semibold : .regular))
            .foregroundStyle(on ? Palette.black : Palette.fog).lineLimit(1)
            .padding(.horizontal, 10).frame(maxWidth: .infinity).frame(height: 24)
            .background {
              if on {
                RoundedRectangle(cornerRadius: 6).fill(Palette.sheet)
                  .shadow(color: .black.opacity(0.08), radius: 1, y: 1)
                  .matchedGeometryEffect(id: "pill", in: pill)
              }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(on ? .isSelected : [])
      }
    }
    .padding(2)
    .background(RoundedRectangle(cornerRadius: 8).fill(Palette.soft))
    .animation(reduceMotion ? nil : Motion.spring, value: selection)
  }
}
