import AppKit
import SwiftUI

// Modal cards and segmented choices drawn in the canvas style (board 13)
// instead of the system dialogs and segmented control.

// One modal card at a time, drawn over the whole window by the root view.
// Any screen presents through the environment, so a card is never clipped to
// the panel that asked for it.
@MainActor
final class ModalCenter: ObservableObject {
  @Published fileprivate var card: AnyView?
  private var onDismiss: (() -> Void)?

  func present<Card: View>(onDismiss: (() -> Void)? = nil, @ViewBuilder _ card: () -> Card) {
    self.onDismiss?()
    self.onDismiss = onDismiss
    self.card = AnyView(card())
  }
  func dismiss() {
    card = nil
    let done = onDismiss
    onDismiss = nil
    done?()
  }

  // A yes/no question. A destructive action gets the red button.
  func confirm(
    title: String, message: String, action: String, destructive: Bool = true,
    perform: @escaping () -> Void
  ) {
    present {
      DialogCard(title: title, message: message) {
        Button("Cancel") { self.dismiss() }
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
          // The shadow belongs to the card's shape; on the whole card it would
          // also fall from every field and fill inside it.
          card
            .background(
              RoundedRectangle(cornerRadius: 12).fill(Palette.sheet)
                .shadow(color: .black.opacity(0.16), radius: 20, y: 12))
            .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Palette.rule))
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
      Text(title).font(Typeface.text(14, .semibold)).foregroundStyle(Palette.black)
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
      .foregroundStyle(label)
      .padding(.horizontal, 12).frame(height: 30)
      .background(RoundedRectangle(cornerRadius: 7).fill(fill))
      .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(kind == .secondary ? Palette.rule : .clear))
      .opacity(enabled ? (configuration.isPressed ? 0.8 : 1) : 0.4)
      .scaleEffect(configuration.isPressed && !reduceMotion ? 0.97 : 1)
      .animation(.easeOut(duration: Motion.quick), value: configuration.isPressed)
  }
  // The primary fill flips with the appearance, so its label follows the sheet.
  private var label: Color {
    switch kind {
    case .primary: Palette.sheet
    case .secondary: Palette.black
    case .destructive: .white
    }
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
        // A tick every 10%; the value snaps to one when dragged close to it.
        ForEach(ticks, id: \.self) { tick in
          Capsule().fill(tick == value ? Palette.black : Palette.faint)
            .frame(width: 1.5, height: tick == value ? 10 : 6)
            .offset(x: width * fraction(of: tick) - 0.75, y: 9)
        }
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
    .frame(height: 30, alignment: .top)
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

  private var fraction: CGFloat { fraction(of: value) }
  private func fraction(of value: Double) -> CGFloat {
    CGFloat((value - range.lowerBound) / (range.upperBound - range.lowerBound))
  }
  private var ticks: [Double] {
    stride(from: (range.lowerBound / 10).rounded(.up) * 10, through: range.upperBound, by: 10).map { $0 }
  }
  // Within 2 points of a tick the value lands on it, with a tap from the trackpad.
  private func set(_ fraction: CGFloat) {
    let raw = range.lowerBound + Double(min(max(fraction, 0), 1)) * (range.upperBound - range.lowerBound)
    let near = ticks.min { abs($0 - raw) < abs($1 - raw) }
    let next = near.map { abs($0 - raw) <= 2 ? $0 : raw.rounded() } ?? raw.rounded()
    if next != value, ticks.contains(next) {
      NSHapticFeedbackManager.defaultPerformer.perform(.alignment, performanceTime: .now)
    }
    value = next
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
    .accessibilityValue(configuration.isOn ? "On" : "Off")
  }
}

// Work in progress: the lime "now" dot, breathing only while it is shown.
struct WorkingDot: View {
  @State private var breathe = false
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  var body: some View {
    Circle().fill(Palette.lime).overlay(Circle().strokeBorder(Palette.onLime, lineWidth: 1.2))
      .frame(width: 8, height: 8)
      .scaleEffect(breathe ? 1.3 : 1)
      .frame(width: 14, height: 14)
      .onAppear {
        guard !reduceMotion else { return }
        withAnimation(.easeInOut(duration: 0.8).repeatForever()) { breathe = true }
      }
      .accessibilityLabel("In progress")
  }
}

// Saved evidence or the task's full diff, in a card over the window. Each
// changed file shows its colored patch.
struct DetailCard: View {
  let title: String
  let text: String
  let changes: WorkspaceChanges?
  let close: () -> Void

  var body: some View {
    VStack(spacing: 0) {
      HStack(spacing: 8) {
        Text(title).font(Typeface.text(14, .semibold)).foregroundStyle(Palette.black)
        if let changes {
          Text("\(changes.files.count) files").font(Typeface.text(12)).foregroundStyle(Palette.fog)
        }
        Spacer()
        Button(action: close) {
          Image(systemName: "xmark").font(.system(size: 11, weight: .semibold)).foregroundStyle(Palette.ink)
        }
        .buttonStyle(.tactile(.ghost)).keyboardShortcut(.cancelAction).help("Close")
      }
      .padding(.horizontal, 18).frame(height: 48)
      Rectangle().fill(Palette.rule).frame(height: 1)
      ScrollView([.vertical, .horizontal]) {
        VStack(alignment: .leading, spacing: 18) {
          if let changes {
            if changes.files.isEmpty {
              Text("No changed files").font(Typeface.text(12.5)).foregroundStyle(Palette.fog)
            }
            ForEach(changes.files, id: \.display_path) { file in
              VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                  Text(file.display_path).font(Typeface.mono(12, .semibold)).foregroundStyle(Palette.black)
                  if let add = file.additions, add > 0 {
                    Text("+\(add)").font(Typeface.mono(11.5)).foregroundStyle(Palette.added)
                  }
                  if let del = file.deletions, del > 0 {
                    Text("−\(del)").font(Typeface.mono(11.5)).foregroundStyle(Palette.red)
                  }
                }
                if let patch = file.patch, !file.patch_omitted {
                  PatchText(patch: patch)
                } else {
                  Text("No preview. The file is binary or too large.").font(Typeface.text(12))
                    .foregroundStyle(Palette.fog)
                }
              }
            }
          } else {
            Text(text).font(Typeface.mono(11.5)).foregroundStyle(Palette.ink).textSelection(.enabled)
              .fixedSize()
          }
        }
        .padding(18)
        // A short diff starts at the top left instead of floating in the middle.
        .frame(minWidth: 760, minHeight: 511, alignment: .topLeading)
      }
    }
    .frame(width: 760, height: 560)
  }
}

// The rounded card that holds a message: the task's message box, the new-task
// request and the card that replaces it while the workspace is made. Emphasis
// marks a reply the Lead is waiting for.
extension View {
  func inputCard(emphasis: Bool = false) -> some View {
    background(RoundedRectangle(cornerRadius: 20).fill(Palette.sheet))
      .clipShape(RoundedRectangle(cornerRadius: 20))
      .overlay(
        RoundedRectangle(cornerRadius: 20).strokeBorder(
          emphasis ? Palette.black : Palette.rule, lineWidth: emphasis ? 1.5 : 1))
      .shadow(color: .black.opacity(0.1), radius: 14, y: 8)
  }
}

// Models grouped by provider and account, each marked with the provider's
// color. A provider with several accounts gets one section per account, so a
// choice names both the model and the account it runs on.
struct ModelMenuItems: View {
  let capabilities: [ModelCapability]
  var checked: ModelIdentity? = nil
  let choose: (ModelCapability) -> Void

  private struct Group: Identifiable {
    let provider: String
    let account: String
    let title: String
    let items: [ModelCapability]
    var id: String { provider + "/" + account }
  }

  private var groups: [Group] {
    var keys: [(String, String)] = []
    for capability in capabilities
    where !keys.contains(where: { $0 == (capability.model.provider, capability.model.account) }) {
      keys.append((capability.model.provider, capability.model.account))
    }
    let rank = ["anthropic": 0, "openai": 1, "google": 2]
    keys.sort { (rank[$0.0] ?? 9, $0.1) < (rank[$1.0] ?? 9, $1.1) }
    return keys.map { provider, account in
      let items = capabilities.filter { $0.model.provider == provider && $0.model.account == account }
      let several = keys.filter { $0.0 == provider }.count > 1
      let label = items.first?.account_label ?? "Default"
      let name = ProviderName.text(provider)
      return Group(provider: provider, account: account, title: several ? "\(name) · \(label)" : name, items: items)
    }
  }

  var body: some View {
    ForEach(groups) { group in
      Section(group.title) {
        ForEach(group.items, id: \.model) { capability in
          Toggle(
            isOn: Binding(get: { checked == capability.model }, set: { _ in choose(capability) })
          ) {
            Label { Text(capability.model.model) } icon: { ProviderDot.image(group.provider) }
          }
        }
      }
    }
  }

  // The account a model runs on, when its provider has more than one.
  static func accountLabel(_ model: ModelIdentity, in capabilities: [ModelCapability]) -> String? {
    let accounts = Set(capabilities.filter { $0.model.provider == model.provider }.map(\.model.account))
    guard accounts.count > 1 else { return nil }
    return capabilities.first { $0.model == model }?.account_label ?? "Default"
  }
}

// A colored dot as a non-template image; menus otherwise draw icons in one tone.
@MainActor enum ProviderDot {
  private static var cache: [String: NSImage] = [:]
  static func image(_ provider: String) -> Image {
    if let image = cache[provider] { return Image(nsImage: image) }
    let colors = ProviderMark.multicolor(provider)
      ? Palette.google.map { NSColor($0) } : [NSColor(Palette.provider(provider))]
    let image = NSImage(size: NSSize(width: 12, height: 12), flipped: false) { rect in
      let dot = rect.insetBy(dx: 2.5, dy: 2.5)
      let center = NSPoint(x: dot.midX, y: dot.midY)
      for (index, color) in colors.enumerated() {
        color.setFill()
        let path = NSBezierPath()
        if colors.count == 1 {
          path.appendOval(in: dot)
        } else {
          let start = 90 - CGFloat(index) * 360 / CGFloat(colors.count)
          path.move(to: center)
          path.appendArc(
            withCenter: center, radius: dot.width / 2, startAngle: start,
            endAngle: start - 360 / CGFloat(colors.count), clockwise: true)
          path.close()
        }
        path.fill()
      }
      return true
    }
    image.isTemplate = false
    cache[provider] = image
    return Image(nsImage: image)
  }
}

// A provider's dot: one color, or Google's four for Antigravity.
struct ProviderMark: View {
  let provider: String
  var size: CGFloat = 6
  static func multicolor(_ provider: String) -> Bool {
    ["google", "gemini", "antigravity"].contains(provider)
  }
  var body: some View {
    Group {
      if Self.multicolor(provider) {
        Circle().fill(
          AngularGradient(
            stops: Palette.google.enumerated().flatMap { index, color in
              [Gradient.Stop(color: color, location: Double(index) / 4),
               Gradient.Stop(color: color, location: Double(index + 1) / 4)]
            }, center: .center, angle: .degrees(-90)))
      } else {
        Circle().fill(Palette.provider(provider))
      }
    }
    .frame(width: size, height: size)
  }
}
