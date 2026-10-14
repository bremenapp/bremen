import AppKit
import SwiftUI

// Design tokens from the canvas (direction A, "signal"). Colors resolve per
// appearance; semantic meaning stays fixed: lime = working now, filled black =
// the user's turn, red = a problem. Provider colors appear only beside model names
// and usage meters.
enum Palette {
  static let paper = dynamic(light: 0xF3F4F6, dark: 0x101113)
  static let sheet = dynamic(light: 0xFFFFFF, dark: 0x17181B)
  static let black = dynamic(light: 0x000000, dark: 0xF2F3F5)
  static let ink = dynamic(light: 0x2A2D33, dark: 0xC8CCD2)
  static let fog = dynamic(light: 0x646A74, dark: 0x8C929C)
  static let rule = dynamic(light: 0xE3E5E9, dark: 0x2A2D33)
  static let soft = dynamic(light: 0xECEEF1, dark: 0x25282D)
  static let faint = dynamic(light: 0xA3A8B0, dark: 0x5C626C)
  static let lime = rgb(0xC4F042)
  static let red = dynamic(light: 0xD63A2A, dark: 0xFF6B5B)
  static let added = dynamic(light: 0x2F9E5B, dark: 0x4CC27A)

  // The lead trunk and role branches.
  static let trunk = dynamic(light: 0x2A2D33, dark: 0xC8CCD2)
  static let branch = dynamic(light: 0xC9CDD3, dark: 0x3A3D44)

  // Sitta checks are terminal blocks in both appearances.
  static let checkBackground = dynamic(light: 0x15171A, dark: 0x0B0C0E)
  static let checkEdge = dynamic(light: 0x15171A, dark: 0x2A2D33)
  static let checkText = rgb(0xC8CCD2)
  static let checkCommand = rgb(0xF2F3F5)
  static let checkMuted = rgb(0x8C929C)
  static let checkFailure = rgb(0xFF8B7E)
  static let checkFailureEdge = rgb(0xFF6B5B)

  static func provider(_ id: String) -> Color {
    switch id {
    case "anthropic", "claude": rgb(0xD97757)
    case "openai", "codex": rgb(0x10A37F)
    case "google", "gemini", "antigravity": rgb(0x4285F4)
    default: faint
    }
  }

  private static func rgb(_ hex: UInt32) -> Color {
    Color(nsColor: color(hex))
  }
  private static func dynamic(light: UInt32, dark: UInt32) -> Color {
    Color(
      nsColor: NSColor(name: nil) { appearance in
        appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? color(dark) : color(light)
      })
  }
  private static func color(_ hex: UInt32) -> NSColor {
    NSColor(
      srgbRed: CGFloat((hex >> 16) & 0xFF) / 255, green: CGFloat((hex >> 8) & 0xFF) / 255,
      blue: CGFloat(hex & 0xFF) / 255, alpha: 1)
  }
}

// Every font goes through these tokens. System faces stand in for the canvas
// faces (Geist, IBM Plex Sans KR, Geist Mono) so the app ships no font files;
// swapping a family here changes the whole app.
enum Typeface {
  static func text(_ size: CGFloat, _ weight: Font.Weight = .regular) -> Font {
    .system(size: size, weight: weight)
  }
  // Paths, commands and numbers only, never Korean prose.
  static func mono(_ size: CGFloat, _ weight: Font.Weight = .regular) -> Font {
    .system(size: size, weight: weight, design: .monospaced)
  }
}

enum Motion {
  static let quick = 0.12
  static let standard = 0.2
  static let slow = 0.32
  static let ease = Animation.timingCurve(0.2, 0.8, 0.2, 1, duration: standard)
  static let spring = Animation.spring(response: 0.32, dampingFraction: 0.72)
}
