import SwiftUI
import UIKit

/// The desktop UI's design tokens (crates/teamcraft-ui/style/main/000-tokens.css), the same values as the
/// Android theme, so the apps look alike. Each color has a light and a dark value.
enum Theme {
  static var accent: Color { themed(\.accent, light: 0x005DFC, dark: 0x5C9DFF) }
  static var onAccent: Color { themed(\.onAccent, light: 0xFFFFFF, dark: 0x04122E) }
  static var accentSoft: Color { themed(\.accentSoft, light: 0xE3EDFF, dark: 0x182A47) }
  static var accentStrong: Color { themed(\.accentStrong, light: 0x004BD3, dark: 0x8AB8FF) }
  static let background = dynamic(light: 0xF5F5F5, dark: 0x161616)
  static let surface = dynamic(light: 0xFFFFFF, dark: 0x1E1E1E)
  static let text = dynamic(light: 0x1D1D1D, dark: 0xF5F5F5)
  static let textMuted = dynamic(light: 0x545454, dark: 0xB0B0B0)
  /// Dividers and card edges.
  static let border = dynamic(light: 0xDDDDDD, dark: 0x363636)
  /// Edges of fields and controls: 3:1 against the surface (WCAG 1.4.11).
  static let controlBorder = dynamic(light: 0x858585, dark: 0x7A7A7A)
  static let danger = dynamic(light: 0xC0392B, dark: 0xFF7A6B)
  /// Unread and mention badges; white numbers on it need 4.5:1.
  static var badge: Color { themed(\.badge, light: 0xC8441F, dark: 0xC8441F) }
  /// A running call, in the bar back to it and in lists: dark enough for white text (5.3:1), the
  /// same green as on Android.
  static let call = dynamic(light: 0x1E7A50, dark: 0x1E7A50)
  /// The phone symbol of a running call on the app's surfaces (3:1 and more in both schemes).
  static let callSymbol = dynamic(light: 0x1E7A50, dark: 0x4CC38A)
  static let mentionBackground = dynamic(light: 0xFFF2CC, dark: 0x4A3B10)
  static let mentionText = dynamic(light: 0x6A4B00, dark: 0xFFD978)
  /// Own message bubbles: the accent, a deeper shade of it in dark mode so white text stays
  /// readable (4.5:1 and more in both).
  static var ownBubble: Color { themed(\.selected, light: 0x005DFC, dark: 0x1F57C2) }
  static let onOwnBubble = Color.white
  /// Other people's bubbles: a neutral tone that stands off the conversation's background.
  static let otherBubble = dynamic(light: 0xEBEBEB, dark: 0x2C2C2C)

  /// The online dot (`Presence.online`); the theme's colour (3:1 on the surfaces) or the system green.
  static var presence: Color {
    ColorThemeModel.shared.isThemed ? themed(\.presence, light: 0, dark: 0) : .green
  }

  static let radius: CGFloat = 12
  static let spacing: CGFloat = 12

  /// A colour the colour theme (#1493) sets, or the given light and dark values without a theme.
  /// Read while a view builds its body, so the view is built again when the theme changes.
  private static func themed(_ token: KeyPath<AppThemeTokens, UInt32>, light: UInt32, dark: UInt32) -> Color {
    ColorThemeModel.shared.color(token, fallback: (light, dark))
  }

  private static func dynamic(light: UInt32, dark: UInt32) -> Color {
    ColorThemeModel.dynamic(light: light, dark: dark)
  }
}

extension UIColor {
  convenience init(hex: UInt32) {
    self.init(
      red: CGFloat((hex >> 16) & 0xFF) / 255,
      green: CGFloat((hex >> 8) & 0xFF) / 255,
      blue: CGFloat(hex & 0xFF) / 255,
      alpha: 1)
  }
}

/// A filled call-to-action button in the accent color.
struct PrimaryButtonStyle: ButtonStyle {
  @Environment(\.isEnabled) private var isEnabled

  func makeBody(configuration: Configuration) -> some View {
    configuration.label
      .font(.app(.headline))
      .frame(maxWidth: .infinity)
      .padding(.vertical, 14)
      .background(Theme.accent.opacity(isEnabled ? (configuration.isPressed ? 0.8 : 1) : 0.4))
      .foregroundStyle(Theme.onAccent)
      .clipShape(RoundedRectangle(cornerRadius: Theme.radius))
  }
}

/// A round avatar with the name's initials.
struct AvatarView: View {
  let name: String
  var size: CGFloat = 36

  var body: some View {
    Text(Self.initials(of: name))
      .font(.system(size: size * 0.4, weight: .semibold))
      .foregroundStyle(Theme.accentStrong)
      .frame(width: size, height: size)
      .background(Theme.accentSoft)
      .clipShape(Circle())
      .accessibilityHidden(true)
  }

  static func initials(of name: String) -> String {
    let words = name.split(separator: " ").prefix(2)
    let letters = words.compactMap { $0.first }.map { String($0).uppercased() }
    return letters.isEmpty ? "?" : letters.joined()
  }
}

/// An unread or mention counter: red for mentions, quiet for plain unread.
struct CountBadge: View {
  let count: UInt32
  var tone: BadgeTone = .mention

  var body: some View {
    Text(count > 99 ? "99+" : "\(count)")
      .font(.app(.caption2).weight(.bold))
      .foregroundStyle(tone == .mention ? Color.white : Theme.textMuted)
      .padding(.horizontal, 7)
      .padding(.vertical, 2)
      .background(tone == .mention ? Theme.badge : Color(.tertiarySystemFill))
      .clipShape(Capsule())
  }
}

/// The unread number next to a conversation's name in the chat list (#897). Count, label and tone
/// come from the shared rule (`rowBadge`): red for a conversation that notifies and for mentions,
/// grey for a muted one. The minimum width keeps the name from shifting while the count changes.
struct RowCountBadge: View {
  let badge: RowBadge
  let isMuted: Bool
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  var body: some View {
    Text(badge.label)
      .font(.app(.caption2).weight(.bold))
      .monospacedDigit()
      .foregroundStyle(badge.tone == .red ? Color.white : Theme.textMuted)
      .padding(.horizontal, 7)
      .padding(.vertical, 2)
      .frame(minWidth: 24)
      .background(badge.tone == .red ? Theme.badge : Color(.tertiarySystemFill))
      .clipShape(Capsule())
      // A count that changes while the row is on screen pops, as on the web and Android (#302).
      .popOnChange(of: badge.count, reduceMotion: reduceMotion)
      .accessibilityElement(children: .ignore)
      .accessibilityLabel(
        // A red badge in a muted conversation counts only its mentions.
        isMuted && badge.tone == .red
          ? Text("chat_mentions \(Int(badge.count))")
          : Text("chat_unread \(Int(badge.count))")
      )
  }
}
