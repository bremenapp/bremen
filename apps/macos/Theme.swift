import AppKit
import SwiftUI

// Design tokens from the canvas (direction A, "signal"; Bremen ink and brass).
// The dark appearance is neutral graphite. Colors resolve per appearance.
// Status marks differ by shape first: an arc turns while work moves, an amber
// dot waits for the user, and nothing shows when there is nothing to look at.
// Ink marks actions, never a status. Provider colors appear only beside model
// names and usage meters.
nonisolated enum Palette {
  // The window's frame and sidebar, the sheets laid on it, and the white of
  // cards, composers and popovers on a sheet.
  static let paper = dynamic(light: 0xF3F3F1, dark: 0x131416)
  static let sheet = dynamic(light: 0xFBFBFA, dark: 0x1B1C1F)
  static let card = dynamic(light: 0xFFFFFF, dark: 0x232428)
  static let ink = dynamic(light: 0x18191C, dark: 0xECECEA)
  // Second-level text: what a role is doing, a choice's note.
  static let quiet = dynamic(light: 0x50535A, dark: 0xB4B6BB)
  // Third-level text: labels, times and placeholders.
  static let fog = dynamic(light: 0x6C6F76, dark: 0x969AA1)
  static let rule = dynamic(light: 0xE6E6E6, dark: 0x2F3033)
  // Lines between rows, lighter than the rule.
  static let hair = dynamic(light: 0xEEEEEE, dark: 0x27282B)
  // Below fog: facts about the conversation rather than its content.
  static let faint = dynamic(light: 0x9AA0A8, dark: 0x6E7178)
  static let soft = dynamic(light: 0xF0F0ED, dark: 0x2A2B2F)
  // The chosen row on the sidebar and on a sheet: one tint on two papers.
  static let selection = dynamic(light: 0xE4E4E2, dark: 0x222325)
  static let sheetSelection = dynamic(light: 0xECECEB, dark: 0x2A2B2D)
  // An unlit usage cell.
  static let gauge = dynamic(light: 0xE6E6E5, dark: 0x1F2022)
  static let red = dynamic(light: 0xC8321A, dark: 0xE8503A)
  static let added = dynamic(light: 0x2F8F5B, dark: 0x52C985)
  // GitHub's merged purple, for a merged pull request only.
  static let merged = dynamic(light: 0x7A5AC8, dark: 0xA371F7)
  static let meter = rgb(0x5C5C5C)
  // Changed lines in a diff.
  static let addedFill = dynamic(light: 0xE6F0E9, dark: 0x1D2824)
  static let removedFill = dynamic(light: 0xF7EBE8, dark: 0x281D1E)

  // Ink for primary actions and recommendations, so color is left to status.
  static let brand = dynamic(light: 0x18191C, dark: 0xECECEA)
  static let onBrand = dynamic(light: 0xFFFFFF, dark: 0x18191C)

  // Bremen's brass, from the statue's donkey legs rubbed gold by visitors. Only
  // the mark and what Bremen recommends use it, so it stays an accent.
  static let brass = dynamic(light: 0xA2742A, dark: 0xC79A4E)
  static let brassFill = rgb(0xD9B26B)

  static let markTile = dynamic(light: 0x18191C, dark: 0x2A2B2F)

  static let tileInk = dynamic(light: 0xBDBEC2, dark: 0x74777E)

  // The user's turn: always a dot, in both appearances.
  static let turn = rgb(0xE4A23A)

  // The island is black in both appearances.
  enum Island {
    static let fill = Color.black
    static let tile = Palette.rgb(0x2E2F34)
    static let note = Color.white.opacity(0.58)
  }

  // Lines under folded detail.
  static let trunk = dynamic(light: 0x18191C, dark: 0xC6C8CC)
  static let branch = dynamic(light: 0xC9CDD3, dark: 0x45474C)

  // Check output: a quiet gray panel in the light appearance, a terminal block in the dark.
  static let checkBackground = dynamic(light: 0xF4F5F7, dark: 0x111214)
  static let checkEdge = dynamic(light: 0xE6E8EB, dark: 0x303236)
  static let checkText = dynamic(light: 0x22252A, dark: 0xC8CCD2)
  static let checkCommand = dynamic(light: 0x18191C, dark: 0xF2F3F5)
  static let checkMuted = dynamic(light: 0x6B7079, dark: 0x8C929C)
  static let checkFailure = dynamic(light: 0xC8321A, dark: 0xFF8B7E)
  static let checkFailureEdge = dynamic(light: 0xC8321A, dark: 0xFF6B5B)

  // Brand keys come from the host. A new brand needs no UI provider-list change.
  private static let providerPalettes: [String: [Color]] = [
    "anthropic": [rgb(0xC8694A)],
    "openai": [rgb(0x6255CC)],
    "google": [rgb(0x4285F4), rgb(0xEA4335), rgb(0xFBBC04), rgb(0x34A853)],
  ]
  @MainActor static func providerColors(_ id: String) -> [Color] {
    providerPalettes[ProviderDirectory.info(id)?.brand_key ?? ""] ?? [fog]
  }
  @MainActor static func provider(_ id: String) -> Color { providerColors(id)[0] }

  // Black at a different strength per appearance, for shadows.
  static func shade(light: Double, dark: Double) -> Color {
    Color(
      nsColor: NSColor(name: nil) { appearance in
        .black.withAlphaComponent(appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? dark : light)
      })
  }
  fileprivate static func rgb(_ hex: UInt32) -> Color {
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
// Product decision: text uses three sizes, 12 for secondary lines, 14 for body
// and 16 for headings; 20 and 24 are only for empty-state and error titles.
// Names and emphasis are medium. Semibold is only for titles of 20pt and up and
// for an unread task's title in the sidebar.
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
  // The same faces for AppKit text, such as the light that passes over working lines.
  static func nsText(_ size: CGFloat, _ weight: Font.Weight = .regular) -> NSFont {
    nsFont("Geist", size, weight) ?? .systemFont(ofSize: size, weight: weight.nsWeight)
  }
  static func nsMono(_ size: CGFloat, _ weight: Font.Weight = .regular) -> NSFont {
    nsFont("Geist Mono", size, weight) ?? .monospacedSystemFont(ofSize: size, weight: weight.nsWeight)
  }
  private static func resolve(_ family: String, _ size: CGFloat, _ weight: Font.Weight) -> Font? {
    nsFont(family, size, weight).map(Font.init)
  }
  private static func nsFont(_ family: String, _ size: CGFloat, _ weight: Font.Weight) -> NSFont? {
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
    return font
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
// contact shadow with a soft ambient one, both falling downward. The dark sheet swallows
// shadows, so in the dark appearance they deepen and the sheet's hairline
// carries the edge.
enum Elevation {
  case card, sheet, floating, modal

  // The paper margin around a sheet and the gap between two sheets.
  nonisolated static let margin: CGFloat = 6
  static let radius: CGFloat = 12

  fileprivate typealias Layer = (light: Double, dark: Double, radius: CGFloat, y: CGFloat)
  fileprivate var layers: (contact: Layer, ambient: Layer) {
    switch self {
    case .card: ((0.05, 0.4, 1, 1), (0.06, 0.3, 6, 3))
    case .sheet: ((0.04, 0.5, 1.5, 0.5), (0.03, 0.4, 3, 1))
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
