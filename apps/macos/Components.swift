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
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  func makeBody(configuration: Configuration) -> some View {
    configuration.label
      .font(Typeface.text(12.5, .semibold))
      .foregroundStyle(kind == .secondary ? Palette.black : Color.white)
      .padding(.horizontal, 12).frame(height: 30)
      .background(RoundedRectangle(cornerRadius: 7).fill(fill))
      .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(kind == .secondary ? Palette.rule : .clear))
      .opacity(enabled ? (configuration.isPressed ? 0.8 : 1) : 0.4)
      .scaleEffect(configuration.isPressed && !reduceMotion ? 0.97 : 1)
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

// The usage-cap slider (canvas board 16): a thin track filled to the value and
// a ringed knob. Dragging or arrow keys change it; the change is saved when
// the drag ends, or once after arrow keys stop.
struct CapSlider: View {
  @Binding var value: Double
  var range: ClosedRange<Double> = 1...100
  let label: String
  let commit: () -> Void
  @State private var dragging = false
  @State private var pendingCommit: Task<Void, Never>?
  @FocusState private var focused: Bool
  @Environment(\.isEnabled) private var enabled
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  var body: some View {
    GeometryReader { geometry in
      let width = geometry.size.width
      let x = width * fraction
      ZStack(alignment: .leading) {
        Capsule().fill(Palette.branch).frame(height: 4)
        Capsule().fill(Palette.black).frame(width: max(0, x), height: 4)
        Circle().fill(Palette.sheet).overlay(Circle().strokeBorder(Palette.black, lineWidth: 2))
          .frame(width: 16, height: 16)
          .scaleEffect(dragging && !reduceMotion ? 1.15 : 1)
          .shadow(color: .black.opacity(focused ? 0.25 : 0), radius: 3)
          .offset(x: x - 8)
      }
      .frame(maxHeight: .infinity)
      .contentShape(Rectangle())
      .gesture(
        DragGesture(minimumDistance: 0)
          .onChanged { drag in
            dragging = true
            set(drag.location.x / max(width, 1))
          }
          .onEnded { _ in
            dragging = false
            commit()
          }
      )
    }
    .frame(height: 18)
    .opacity(enabled ? 1 : 0.4)
    .animation(.easeOut(duration: Motion.quick), value: dragging)
    .focusable().focused($focused)
    .onKeyPress(.leftArrow) { step(-1) }
    .onKeyPress(.rightArrow) { step(1) }
    .accessibilityElement()
    .accessibilityLabel(label)
    .accessibilityValue("\(Int(value))%")
    .accessibilityAdjustableAction { direction in
      _ = step(direction == .increment ? 1 : -1)
    }
  }

  private var fraction: CGFloat {
    CGFloat((value - range.lowerBound) / (range.upperBound - range.lowerBound))
  }
  private func set(_ fraction: CGFloat) {
    let raw = range.lowerBound + Double(min(max(fraction, 0), 1)) * (range.upperBound - range.lowerBound)
    value = raw.rounded()
  }
  private func step(_ delta: Double) -> KeyPress.Result {
    guard enabled else { return .ignored }
    value = min(max(value + delta, range.lowerBound), range.upperBound)
    // Held arrow keys save once, shortly after the last step.
    pendingCommit?.cancel()
    pendingCommit = Task { @MainActor in
      try? await Task.sleep(for: .milliseconds(400))
      guard !Task.isCancelled else { return }
      commit()
    }
    return .handled
  }
}

// An on/off switch in the canvas style: gray when off, black when on.
struct SwitchStyle: ToggleStyle {
  @Environment(\.isEnabled) private var enabled
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  func makeBody(configuration: Configuration) -> some View {
    Button {
      configuration.isOn.toggle()
    } label: {
      Capsule().fill(configuration.isOn ? Palette.black : Palette.branch)
        .frame(width: 28, height: 16)
        .overlay(alignment: configuration.isOn ? .trailing : .leading) {
          Circle().fill(Color.white).shadow(color: .black.opacity(0.2), radius: 1, y: 1)
            .frame(width: 12, height: 12).padding(2)
        }
        .animation(reduceMotion ? nil : Motion.spring, value: configuration.isOn)
        .opacity(enabled ? 1 : 0.4)
    }
    .buttonStyle(.plain)
    .accessibilityAddTraits(.isToggle)
    .accessibilityValue(configuration.isOn ? "켜짐" : "꺼짐")
  }
}

// Work in progress: the lime "now" dot, breathing only while it is shown.
struct WorkingDot: View {
  @State private var breathe = false
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  var body: some View {
    Circle().fill(Palette.lime).overlay(Circle().strokeBorder(.black, lineWidth: 1.2))
      .frame(width: 8, height: 8)
      .scaleEffect(breathe ? 1.3 : 1)
      .frame(width: 14, height: 14)
      .onAppear {
        guard !reduceMotion else { return }
        withAnimation(.easeInOut(duration: 0.8).repeatForever()) { breathe = true }
      }
      .accessibilityLabel("진행 중")
  }
}
