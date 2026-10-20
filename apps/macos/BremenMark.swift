import SwiftUI

// Bremen's mark (canvas board 63): a B cut into four different parts, two
// bars, a half circle and a rounded block, drawn in a 64-point box. The app
// shows it only where an app shows its mark: first run and dialogs.
struct BremenMark: Shape {
  func path(in rect: CGRect) -> Path {
    var mark = Path()
    let corner = CGSize(width: 2, height: 2)
    mark.addRoundedRect(in: CGRect(x: 12, y: 7, width: 12, height: 23), cornerSize: corner)
    mark.move(to: CGPoint(x: 27, y: 7))
    mark.addLine(to: CGPoint(x: 34, y: 7))
    mark.addArc(
      center: CGPoint(x: 34, y: 18.5), radius: 11.5, startAngle: .degrees(-90), endAngle: .degrees(90),
      clockwise: false)
    mark.addLine(to: CGPoint(x: 27, y: 30))
    mark.closeSubpath()
    mark.addRoundedRect(in: CGRect(x: 12, y: 33, width: 12, height: 24), cornerSize: corner)
    mark.addPath(
      UnevenRoundedRectangle(bottomTrailingRadius: 8, topTrailingRadius: 8)
        .path(in: CGRect(x: 27, y: 33, width: 25, height: 24)))
    let scale = min(rect.width, rect.height) / 64
    return mark.applying(
      CGAffineTransform(translationX: rect.midX - 32 * scale, y: rect.midY - 32 * scale).scaledBy(x: scale, y: scale))
  }
}

// The mark in polished brass on an ink tile, as on the app icon. The brass is
// the Bremen statue's donkey legs, rubbed gold by visitors.
struct BremenBadge: View {
  var size: CGFloat = 32

  var body: some View {
    RoundedRectangle(cornerRadius: size * 0.25, style: .continuous)
      .fill(LinearGradient(colors: [Self.rgb(0x30343B), Self.rgb(0x1B1E23)], startPoint: .top, endPoint: .bottom))
      .overlay(
        RoundedRectangle(cornerRadius: size * 0.25, style: .continuous).strokeBorder(.white.opacity(0.1), lineWidth: 0.5)
      )
      .frame(width: size, height: size)
      .overlay(
        BremenMark()
          .fill(
            LinearGradient(
              colors: [Self.rgb(0xF3D99A), Self.rgb(0xD4A65A), Self.rgb(0xA9783A)], startPoint: .topLeading,
              endPoint: .bottomTrailing)
          )
          .padding(size * 0.16)
      )
      .accessibilityHidden(true)
  }

  private static func rgb(_ value: UInt32) -> Color {
    Color(
      red: Double(value >> 16 & 0xFF) / 255, green: Double(value >> 8 & 0xFF) / 255, blue: Double(value & 0xFF) / 255)
  }
}
