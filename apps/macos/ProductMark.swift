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
