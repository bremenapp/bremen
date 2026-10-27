import SwiftUI

// Bremen's mark (the canvas's Bremen board): a B cut into four different parts,
// two bars, a half circle and a rounded block, drawn in a 64-point box. The app
// shows it where an app shows its mark: first run, the new task screen and
// dialogs, and small at a task's top right, where it opens the panel.
struct ProductMark: Shape {
  // One part in reading order, or the whole B.
  var part: Int?

  // The point each part turns about, in the 64-point box.
  static let centers = [
    CGPoint(x: 18, y: 18.5), CGPoint(x: 36.25, y: 18.5), CGPoint(x: 18, y: 45), CGPoint(x: 39.5, y: 45),
  ]

  // Polished brass, the Bremen statue's donkey legs rubbed gold by visitors.
  static let brass = LinearGradient(
    colors: [rgb(0xF3D99A), rgb(0xD4A65A), rgb(0xA9783A)], startPoint: .topLeading, endPoint: .bottomTrailing)

  func path(in rect: CGRect) -> Path {
    var mark = Path()
    for index in 0..<4 where part == nil || part == index { Self.add(index, to: &mark) }
    let scale = min(rect.width, rect.height) / 64
    return mark.applying(
      CGAffineTransform(translationX: rect.midX - 32 * scale, y: rect.midY - 32 * scale).scaledBy(x: scale, y: scale))
  }

  private static func add(_ index: Int, to mark: inout Path) {
    let corner = CGSize(width: 2, height: 2)
    switch index {
    case 0: mark.addRoundedRect(in: CGRect(x: 12, y: 7, width: 12, height: 23), cornerSize: corner)
    case 1:
      mark.move(to: CGPoint(x: 27, y: 7))
      mark.addLine(to: CGPoint(x: 34, y: 7))
      mark.addArc(
        center: CGPoint(x: 34, y: 18.5), radius: 11.5, startAngle: .degrees(-90), endAngle: .degrees(90),
        clockwise: false)
      mark.addLine(to: CGPoint(x: 27, y: 30))
      mark.closeSubpath()
    case 2: mark.addRoundedRect(in: CGRect(x: 12, y: 33, width: 12, height: 24), cornerSize: corner)
    default:
      mark.addPath(
        UnevenRoundedRectangle(bottomTrailingRadius: 8, topTrailingRadius: 8)
          .path(in: CGRect(x: 27, y: 33, width: 25, height: 24)))
    }
  }

  static func rgb(_ value: UInt32) -> Color {
    Color(
      red: Double(value >> 16 & 0xFF) / 255, green: Double(value >> 8 & 0xFF) / 255, blue: Double(value & 0xFF) / 255)
  }
}

// The mark in brass on an ink tile, as on the app icon.
struct ProductBadge: View {
  var size: CGFloat = 32

  var body: some View {
    RoundedRectangle(cornerRadius: size * 0.25, style: .continuous)
      .fill(
        LinearGradient(
          colors: [ProductMark.rgb(0x30343B), ProductMark.rgb(0x1B1E23)], startPoint: .top, endPoint: .bottom)
      )
      .overlay(
        RoundedRectangle(cornerRadius: size * 0.25, style: .continuous).strokeBorder(.white.opacity(0.1), lineWidth: 0.5)
      )
      .frame(width: size, height: size)
      .overlay(ProductMark().fill(ProductMark.brass).padding(size * 0.16))
      .accessibilityHidden(true)
  }
}

// The new task screen's mark (the canvas's assemble and scatter motion boards).
// Its parts come together, 80ms apart, when the screen appears. A click throws
// them apart by different amounts and they regroup in four beats. While the
// screen sits idle it stirs on its own about every 8 seconds, more gently; any
// change to `activity` (typing) or the window going to the back restarts the
// wait. Reduce Motion keeps it still.
struct AssemblingMark: View {
  // Sending carries the mark to the corner of the conversation being made.
  static let flight = "new-task-mark"
  // Product decision: the idle stir comes about every 8 seconds.
  static let idle: Duration = .seconds(8)
  var size: CGFloat = 52
  var activity = ""

  private struct Place: Equatable {
    var x: CGFloat = 0
    var y: CGFloat = 0
    var angle: Double = 0
    var shown = true
  }
  // Where each part starts as the screen opens, in points of the 64 box.
  @State private var places = [
    Place(x: -14, y: -10, angle: -14, shown: false), Place(x: 16, y: -12, angle: 12, shown: false),
    Place(x: -12, y: 13, angle: 9, shown: false), Place(x: 17, y: 12, angle: -10, shown: false),
  ]
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @Environment(\.controlActiveState) private var active

  var body: some View {
    let scale = size / 64
    ZStack {
      ForEach(0..<4, id: \.self) { index in
        let place = places[index]
        let center = ProductMark.centers[index]
        ProductMark(part: index).fill(ProductMark.brass)
          .rotationEffect(.degrees(place.angle), anchor: UnitPoint(x: center.x / 64, y: center.y / 64))
          .offset(x: place.x * scale, y: place.y * scale)
          .opacity(place.shown ? 1 : 0)
      }
    }
    .frame(width: size, height: size)
    .contentShape(Rectangle())
    .onTapGesture { scatter() }
    .onAppear { regroup(step: 0.08) }
    .task(id: [activity.hashValue, active == .key ? 1 : 0, reduceMotion ? 1 : 0]) {
      guard active == .key, !reduceMotion else { return }
      while !Task.isCancelled {
        try? await Task.sleep(for: Self.idle)
        if !Task.isCancelled { scatter(gentle: true) }
      }
    }
    .accessibilityHidden(true)
  }

  private func scatter(gentle: Bool = false) {
    guard !reduceMotion else { return }
    let reach: CGFloat = gentle ? 0.45 : 1
    withAnimation(.easeOut(duration: Motion.quick)) {
      places = (0..<4).map { _ in
        Place(
          x: .random(in: 9...22) * reach * (Bool.random() ? 1 : -1),
          y: .random(in: 7...18) * reach * (Bool.random() ? 1 : -1),
          angle: .random(in: 12...32) * reach * (Bool.random() ? 1 : -1))
      }
    }
    // The scattered places must draw before the parts head back.
    Task {
      try? await Task.sleep(for: .seconds(Motion.quick))
      regroup(step: 0.06)
    }
  }

  private func regroup(step: Double) {
    guard !reduceMotion else {
      places = Array(repeating: Place(), count: 4)
      return
    }
    for index in 0..<4 {
      withAnimation(Motion.spring.delay(Double(index) * step)) { places[index] = Place() }
    }
  }
}
