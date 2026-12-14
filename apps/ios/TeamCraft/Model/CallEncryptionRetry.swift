import Foundation

/// The wait after the call's encryption refused this device (#1555, #1624): the SFU says how long
/// until joining again may work, counted on the call screen from when the banner showed, in whole
/// minutes rounded up, as on Android, desktop and web.
enum CallEncryptionRetry {
  /// Whole minutes until calling back may work, rounded up; 0 once it may.
  static func minutesLeft(retryAfterSecs: UInt32, elapsed: Duration) -> Int {
    let left = Duration.seconds(Int64(retryAfterSecs)) - elapsed
    guard left > .zero else { return 0 }
    let (seconds, attoseconds) = left.components
    let wholeSeconds = seconds + (attoseconds > 0 ? 1 : 0)
    return Int((wholeSeconds + 59) / 60)
  }

  /// How long until the minutes left go down by one: the banner's only timer sleeps this long.
  static func untilNextMinute(retryAfterSecs: UInt32, elapsed: Duration) -> Duration {
    let minutes = minutesLeft(retryAfterSecs: retryAfterSecs, elapsed: elapsed)
    guard minutes > 0 else { return .zero }
    let left = Duration.seconds(Int64(retryAfterSecs)) - elapsed
    return left - .seconds((minutes - 1) * 60)
  }

  /// "Try again" works once the wait has passed.
  static func canRetry(minutesLeft: Int) -> Bool { minutesLeft <= 0 }
}
