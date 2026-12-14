import SwiftUI

/// The call's encryption refused this device, or no secured media came in time (#1555, #1624):
/// nobody hears the user and the user hears nobody. Says why, how long until joining again may
/// work (whole minutes, counted from when the banner showed), and offers "Hang up" and "Try again";
/// "Try again" rejoins in place once the wait passed, as on Android, desktop and web. VoiceOver
/// hears the failure when it shows.
struct CallEncryptionBanner: View {
  let retryAfterSecs: UInt32
  let isRetrying: Bool
  let onHangUp: () -> Void
  let onRetry: () -> Void

  @State private var minutesLeft: Int

  init(retryAfterSecs: UInt32, isRetrying: Bool, onHangUp: @escaping () -> Void, onRetry: @escaping () -> Void) {
    self.retryAfterSecs = retryAfterSecs
    self.isRetrying = isRetrying
    self.onHangUp = onHangUp
    self.onRetry = onRetry
    // Disabled from the first frame: "Try again" never flashes enabled before the timer ran.
    _minutesLeft = State(initialValue: CallEncryptionRetry.minutesLeft(retryAfterSecs: retryAfterSecs, elapsed: .zero))
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 8) {
      Label {
        Text("call_encryption_failed")
      } icon: {
        Image(systemName: "exclamationmark.triangle.fill")
          .symbolRenderingMode(.multicolor)
          .accessibilityHidden(true)
      }
      .font(.app(.subheadline).weight(.medium))
      if minutesLeft > 0 {
        Text("call_encryption_retry_in \(minutesLeft)")
          .font(.app(.footnote))
          .foregroundStyle(.white.opacity(0.75))
          .accessibilityAddTraits(.updatesFrequently)
      }
      HStack(spacing: 8) {
        Spacer(minLength: 0)
        Button("call_hang_up", role: .destructive, action: onHangUp)
          .buttonStyle(.bordered)
        // Disabled until the SFU's wait has passed; the line above says how long.
        Button(action: onRetry) {
          if isRetrying {
            ProgressView()
          } else {
            Label("retry", systemImage: "arrow.clockwise")
          }
        }
        .buttonStyle(.borderedProminent)
        .accessibilityLabel(Text("retry"))
        .disabled(!CallEncryptionRetry.canRetry(minutesLeft: minutesLeft) || isRetrying)
      }
    }
    .foregroundStyle(.white)
    .padding(16)
    .frame(maxWidth: .infinity, alignment: .leading)
    .background(.black.opacity(0.7), in: RoundedRectangle(cornerRadius: 16, style: .continuous))
    .accessibilityElement(children: .contain)
    .task(id: retryAfterSecs) { await countDown() }
  }

  /// Says the failure to VoiceOver, then wakes only when the minutes left go down, until the wait
  /// passed. Runs while the banner shows; `ContinuousClock` keeps counting while the phone sleeps.
  private func countDown() async {
    let shownAt = ContinuousClock.now
    minutesLeft = CallEncryptionRetry.minutesLeft(retryAfterSecs: retryAfterSecs, elapsed: .zero)
    announce()
    while !Task.isCancelled {
      let elapsed = ContinuousClock.now - shownAt
      minutesLeft = CallEncryptionRetry.minutesLeft(retryAfterSecs: retryAfterSecs, elapsed: elapsed)
      guard minutesLeft > 0 else { return }
      try? await Task.sleep(for: CallEncryptionRetry.untilNextMinute(retryAfterSecs: retryAfterSecs, elapsed: elapsed))
    }
  }

  /// The failure and the wait, said at once: the user can't hear anybody in the call.
  private func announce() {
    var text = String(localized: "call_encryption_failed")
    if minutesLeft > 0 { text += " " + String(localized: "call_encryption_retry_in \(minutesLeft)") }
    var announcement = AttributedString(text)
    announcement.accessibilitySpeechAnnouncementPriority = .high
    AccessibilityNotification.Announcement(announcement).post()
  }
}
