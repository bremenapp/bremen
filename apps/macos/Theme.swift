import AppKit
import SwiftUI

// Design tokens from the canvas (direction A, "signal"). The dark appearance is
// Slate (canvas board 28): blue-gray from the nuthatch on Sitta's mark. Colors resolve per
// appearance; semantic meaning stays fixed: lime = working now, filled black =
// the user's turn, red = a problem. Provider colors appear only beside model names
// and usage meters.
enum Palette {
  // The window's frame under the sheets, the sidebar on it, and quiet fills.
  static let paper = dynamic(light: 0xF6F6F7, dark: 0x12161D)
  static let sheet = dynamic(light: 0xFFFFFF, dark: 0x1B2029)
  static let black = dynamic(light: 0x000000, dark: 0xE9EEF5)
  static let ink = dynamic(light: 0x22252A, dark: 0xC6CDD8)
  static let fog = dynamic(light: 0x6B7079, dark: 0x8D97A6)
  static let rule = dynamic(light: 0xECEDEF, dark: 0x2A313D)
  static let soft = dynamic(light: 0xF1F2F4, dark: 0x222833)
  static let faint = dynamic(light: 0xA2A7AF, dark: 0x5D6878)
  static let selection = dynamic(light: 0xE7E8EB, dark: 0x2B3340)
  static let lime = rgb(0xC4F042)
  static let red = dynamic(light: 0xE0442F, dark: 0xFF6E62)
  static let added = dynamic(light: 0x2F9E5B, dark: 0x52C985)
  static let meter = rgb(0x5C5C5C)

  // Lime stays lime in both appearances, so its ink stays black.
  static let onLime = rgb(0x000000)

  // Black surfaces with light content: the review launcher and selected tab, the
  // Default badge, and the approval and stop cards. In the dark appearance they
  // rise one step above the sheet instead of turning white.
  enum Solid {
    static let fill = Palette.dynamic(light: 0x000000, dark: 0x2E3644)
    static let text = Palette.rgb(0xFFFFFF)
    static let detail = Palette.rgb(0xD9D9D9)
    static let secondary = Palette.rgb(0xC9C9C9)
    static let muted = Palette.rgb(0xA3A3A3)
    static let edge = Palette.rgb(0x666666)
    static let inset = Palette.rgb(0x1F1F1F)
    static let added = Palette.rgb(0x7DE3A8)
    static let deleted = Palette.rgb(0xFF8F80)
  }

  // The lead trunk and role branches.
  static let trunk = dynamic(light: 0x22252A, dark: 0xC2CBD8)
  static let branch = dynamic(light: 0xC9CDD3, dark: 0x3D4757)

  // Sitta checks are terminal blocks in both appearances.
  static let checkBackground = dynamic(light: 0x15171A, dark: 0x10131A)
  static let checkEdge = dynamic(light: 0x15171A, dark: 0x2E3644)
  static let checkText = rgb(0xC8CCD2)
  static let checkCommand = rgb(0xF2F3F5)
  static let checkMuted = rgb(0x8C929C)
  static let checkFailure = rgb(0xFF8B7E)
  static let checkFailureEdge = rgb(0xFF6B5B)

  // Google's four colors, which the Antigravity mark also draws from.
  static let google: [Color] = [rgb(0x4285F4), rgb(0xEA4335), rgb(0xFBBC04), rgb(0x34A853)]
  static func provider(_ id: String) -> Color {
    switch id {
    case "anthropic", "claude": rgb(0xD97757)
    // Codex's current product gradient, not ChatGPT's older green.
    case "openai", "codex": rgb(0x6F62CD)
    case "google", "gemini", "antigravity": rgb(0x4285F4)
    default: faint
    }
  }

  // Black at a different strength per appearance, for shadows.
  static func shade(light: Double, dark: Double) -> Color {
    Color(
      nsColor: NSColor(name: nil) { appearance in
        .black.withAlphaComponent(appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? dark : light)
      })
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

// Depth: the window is paper, each screen is a sheet laid on it, cards sit on
// the sheet and floating controls rise above it. Every level pairs a tight
// contact shadow with a soft ambient one, both falling downward. Slate swallows
// shadows, so in the dark appearance they deepen and the sheet's hairline
// carries the edge.
enum Elevation {
  case card, sheet, floating, modal

  // The paper margin around a sheet and the gap between two sheets.
  static let margin: CGFloat = 8
  static let radius: CGFloat = 12

  fileprivate typealias Layer = (light: Double, dark: Double, radius: CGFloat, y: CGFloat)
  fileprivate var layers: (contact: Layer, ambient: Layer) {
    switch self {
    case .card: ((0.05, 0.4, 1, 1), (0.06, 0.3, 6, 3))
    case .sheet: ((0.06, 0.5, 1, 0.5), (0.06, 0.4, 12, 3))
    case .floating: ((0.06, 0.5, 1, 1), (0.1, 0.45, 16, 8))
    case .modal: ((0.08, 0.6, 1, 1), (0.18, 0.55, 24, 14))
    }
  }
}

extension View {
  // Put this on a background shape, not on content: on content every glyph
  // casts its own shadow and redraws with it.
  func elevation(_ level: Elevation) -> some View {
    let (contact, ambient) = level.layers
    return shadow(color: Palette.shade(light: contact.light, dark: contact.dark), radius: contact.radius, y: contact.y)
      .shadow(color: Palette.shade(light: ambient.light, dark: ambient.dark), radius: ambient.radius, y: ambient.y)
  }
}

enum Motion {
  static let quick = 0.12
  static let standard = 0.2
  static let slow = 0.32
  static let ease = Animation.timingCurve(0.2, 0.8, 0.2, 1, duration: standard)
  static let spring = Animation.spring(response: 0.32, dampingFraction: 0.72)
}
