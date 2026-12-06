import SwiftUI

/// While the local data moves to its new format, once after the update (store plan S4): a card above
/// the bottom edge with a title and how far it got, so a start that takes longer than usual says
/// why; or, when the device lacks the room for the move, how much to free. It floats over the
/// loading mark or the chat list, whichever shows. Nothing otherwise.
struct StoreMoveNotice: View {
  let state: StoreMoveState

  var body: some View {
    VStack(alignment: .leading, spacing: 10) {
      switch state {
      case .moving(let percent):
        HStack(alignment: .firstTextBaseline) {
          Text("store_move_title")
            .font(.app(.subheadline))
            .frame(maxWidth: .infinity, alignment: .leading)
          Text(Double(percent) / 100, format: .percent.precision(.fractionLength(0)))
            .font(.app(.footnote))
            .monospacedDigit()
            .foregroundStyle(.secondary)
        }
        ProgressView(value: Double(percent), total: 100)
      case .needsSpace(let missingBytes):
        Text("store_move_no_space_title")
          .font(.app(.subheadline).weight(.semibold))
        Text("store_move_no_space_body \(Self.size(missingBytes))")
          .font(.app(.footnote))
          .foregroundStyle(.secondary)
      case .done:
        EmptyView()
      }
    }
    .padding(.horizontal, 16)
    .padding(.vertical, 14)
    .frame(maxWidth: 360, alignment: .leading)
    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
    .shadow(color: .black.opacity(0.12), radius: 12, y: 4)
    .padding(.horizontal, 16)
    // One element: the title with its percent (or the room to free), read as it changes.
    .accessibilityElement(children: .combine)
    .accessibilityAddTraits(.updatesFrequently)
  }

  private static func size(_ bytes: UInt64) -> String {
    ByteCountFormatter.string(fromByteCount: Int64(clamping: bytes), countStyle: .file)
  }
}
