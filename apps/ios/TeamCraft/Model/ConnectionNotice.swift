import Foundation

/// What the strip and the banner say is the core's rule, shared with web, desktop and Android
/// (`connectionNotice`, `teamcraft-ffi`): the app shows what the local store has at once and
/// reconnects quietly; only a connection that is still down after the grace period says so (#713).
extension ConnectionNotice {
  /// Whether the thin "loading new messages" line shows: the device has a network, the connection
  /// is up and the scope still has messages to come (`isCatchingUp`: this conversation's mark in a
  /// conversation, any conversation's in the list; issue #1457, as on Android). Connecting is the
  /// strip's along the top (`ConnectionStripBar`); offline it speaks too.
  static func isSyncing(isOnline: Bool, isCatchingUp: Bool, connection maybeConnection: ConnectionState?) -> Bool {
    guard isOnline, isCatchingUp else { return false }
    if case .connecting = maybeConnection { return false }
    return true
  }
}

extension ConnectionState {
  /// Connected, also on a slow link: what needs the server can go ahead.
  var isConnected: Bool {
    switch self {
    case .connected, .slow: return true
    case .connecting, .offline, .signInRequired, .noRoleLeft: return false
    }
  }
}

extension Date {
  /// Unix milliseconds, as the core takes a moment.
  var unixMs: Int64 { Int64((timeIntervalSince1970 * 1000).rounded()) }
}

/// When the app renews the push registration (the core seals the device token again when that is
/// due). Each renewal needs the server and pauses syncing while it runs (every read of the local
/// store waits for it), so it waits for a connection, runs at most once a day, and a failed attempt
/// is retried after a pause instead of at every reconnect.
enum PushUpkeepSchedule {
  /// How often the reseal check runs; the core reseals after days (`push_reseal_after`).
  static let checkInterval: TimeInterval = 24 * 3600
  /// The pause after any attempt before the next one, also after a failure.
  static let retryPause: TimeInterval = 10 * 60

  /// Whether the registered token's reseal check is due. A clock that went back makes it due.
  static func isRefreshDue(lastCheckedAt maybeLast: Date?, now: Date) -> Bool {
    guard let last = maybeLast else { return true }
    let elapsed = now.timeIntervalSince(last)
    return elapsed < 0 || elapsed >= checkInterval
  }

  /// Whether another attempt may start now, after the last one (this process).
  static func mayAttempt(lastAttemptAt maybeLast: Date?, now: Date) -> Bool {
    guard let last = maybeLast else { return true }
    let elapsed = now.timeIntervalSince(last)
    return elapsed < 0 || elapsed >= retryPause
  }
}
