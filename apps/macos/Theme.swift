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
  // The sidebar is a tone, not a panel: no divider against the sheet.
  static let side = dynamic(light: 0xF6F6F7, dark: 0x0F1012)
  static let selection = dynamic(light: 0xE7E8EB, dark: 0x24262A)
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

// Every font goes through these tokens. The app bundles Geist and Geist Mono for
// Latin text and Pretendard for Hangul (apps/macos/Fonts, OFL; registered by
// ATSApplicationFontsPath). Hangul cascades to Pretendard inside either face.
// Numbers are tabular, as on the canvas. Without the bundled fonts (tests,
// harnesses) the system faces stand in.
enum Typeface {
  static func text(_ size: CGFloat, _ weight: Font.Weight = .regular) -> Font {
    font("Geist", size, weight) ?? .system(size: size, weight: weight).monospacedDigit()
  }
  // Paths, commands and numbers only, never Korean prose.
  static func mono(_ size: CGFloat, _ weight: Font.Weight = .regular) -> Font {
    font("Geist Mono", size, weight) ?? .system(size: size, weight: weight, design: .monospaced)
  }

  // Views ask for fonts on every render; resolving a descriptor each time is wasted work.
  private final class Cache: @unchecked Sendable {
    private let lock = NSLock()
    private var fonts: [String: Font?] = [:]
    func font(_ key: String, _ make: () -> Font?) -> Font? {
      lock.lock()
      defer { lock.unlock() }
      if let hit = fonts[key] { return hit }
      let made = make()
      fonts[key] = made
      return made
    }
  }
  private static let cache = Cache()

  private static func font(_ family: String, _ size: CGFloat, _ weight: Font.Weight) -> Font? {
    cache.font("\(family)|\(size)|\(weight.nsWeight.rawValue)") { resolve(family, size, weight) }
  }
  private static func resolve(_ family: String, _ size: CGFloat, _ weight: Font.Weight) -> Font? {
    let traits = [NSFontDescriptor.TraitKey.weight: weight.nsWeight.rawValue]
    // The cascade needs the same weight, or Hangul stays regular in bold text.
    let hangul = NSFontDescriptor(fontAttributes: [.family: "Pretendard Variable", .traits: traits])
    let descriptor = NSFontDescriptor(fontAttributes: [
      .family: family,
      .traits: traits,
      .cascadeList: [hangul],
      .featureSettings: [[
        NSFontDescriptor.FeatureKey.typeIdentifier: kNumberSpacingType,
        NSFontDescriptor.FeatureKey.selectorIdentifier: kMonospacedNumbersSelector,
      ]],
    ])
    guard let font = NSFont(descriptor: descriptor, size: size), font.familyName == family else {
      return nil
    }
    return Font(font)
  }
}

extension Font.Weight {
  fileprivate var nsWeight: NSFont.Weight {
    switch self {
    case .ultraLight: .ultraLight
    case .thin: .thin
    case .light: .light
    case .medium: .medium
    case .semibold: .semibold
    case .bold: .bold
    case .heavy: .heavy
    case .black: .black
    default: .regular
    }
  }
}

enum Motion {
  static let quick = 0.12
  static let standard = 0.2
  static let slow = 0.32
  static let ease = Animation.timingCurve(0.2, 0.8, 0.2, 1, duration: standard)
  static let spring = Animation.spring(response: 0.32, dampingFraction: 0.72)
}
