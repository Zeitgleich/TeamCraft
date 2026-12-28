import SwiftUI

/// To the oldest message with others' reactions the user hasn't seen: a heart with their count,
/// above the way down.
struct ReactionJumpButton: View {
  let count: Int
  let action: () -> Void

  var body: some View {
    Button(action: action) {
      Image(systemName: "heart")
        .font(.app(.body).weight(.semibold))
        // 44 pt: the smallest touch target the Human Interface Guidelines allow.
        .frame(width: 44, height: 44)
        .background(.regularMaterial)
        .clipShape(Circle())
        .overlay(alignment: .topTrailing) {
          CountBadge(count: UInt32(min(count, 999)), tone: .unread).offset(x: 6, y: -6)
        }
    }
    .buttonStyle(.plain)
    .accessibilityLabel(Text("jump_to_reaction \(count)"))
  }
}

/// Back to the newest message, with how many arrived below.
struct JumpDownButton: View {
  let count: Int
  let action: () -> Void

  var body: some View {
    Button(action: action) {
      Image(systemName: "chevron.down")
        .font(.app(.body).weight(.semibold))
        // 44 pt: the smallest touch target the Human Interface Guidelines allow.
        .frame(width: 44, height: 44)
        .background(.regularMaterial)
        .clipShape(Circle())
        .overlay(alignment: .topTrailing) {
          if count > 0 { CountBadge(count: UInt32(min(count, 999)), tone: .unread).offset(x: 6, y: -6) }
        }
    }
    .buttonStyle(.plain)
    .accessibilityLabel(count > 0 ? Text("jump_down_new \(count)") : Text("jump_down"))
  }
}
