import XCTest

@testable import TeamCraft

/// What shows when is the core's rule, tested in Rust (`connection_notice.rs`).
final class ConnectionNoticeTests: XCTestCase {
  private let start = Date(timeIntervalSince1970: 1_800_000_000)

  func testTheCoresRuleReachesTheApp() {
    let down = connectionObserved(
      down: ConnectionDownSince(), isOnline: true, maybeConnection: .connecting, isSyncStartFailing: false,
      nowMs: start.unixMs)
    func notice(at seconds: TimeInterval) -> ConnectionNotice? {
      connectionNotice(
        isOnline: true, maybeConnection: .connecting, down: down, isSyncStartFailing: false,
        nowMs: start.addingTimeInterval(seconds).unixMs)
    }
    XCTAssertNil(notice(at: 1.5))
    XCTAssertEqual(notice(at: 2), .connecting)
    XCTAssertEqual(connectionStrip(notice: .connecting), .connecting)
  }

  func testASlowLinkIsConnected() {
    XCTAssertTrue(ConnectionState.slow.isConnected)
  }

  func testPushUpkeepRunsDailyAndPausesAfterAnAttempt() {
    XCTAssertTrue(PushUpkeepSchedule.isRefreshDue(lastCheckedAt: nil, now: start))
    XCTAssertFalse(PushUpkeepSchedule.isRefreshDue(lastCheckedAt: start, now: start.addingTimeInterval(3600)))
    XCTAssertTrue(PushUpkeepSchedule.isRefreshDue(lastCheckedAt: start, now: start.addingTimeInterval(86_400)))
    XCTAssertTrue(PushUpkeepSchedule.isRefreshDue(lastCheckedAt: start, now: start.addingTimeInterval(-60)))
    XCTAssertFalse(PushUpkeepSchedule.mayAttempt(lastAttemptAt: start, now: start.addingTimeInterval(60)))
    XCTAssertTrue(PushUpkeepSchedule.mayAttempt(lastAttemptAt: start, now: start.addingTimeInterval(600)))
  }

  func testSyncingLineFollowsTheScopesCatchUpAndTheConnection() {
    XCTAssertTrue(ConnectionNotice.isSyncing(isOnline: true, isCatchingUp: true, connection: .connected))
    // Connecting is the strip's.
    XCTAssertFalse(ConnectionNotice.isSyncing(isOnline: true, isCatchingUp: false, connection: .connecting))
    XCTAssertFalse(ConnectionNotice.isSyncing(isOnline: true, isCatchingUp: true, connection: .connecting))
    XCTAssertFalse(ConnectionNotice.isSyncing(isOnline: true, isCatchingUp: false, connection: .connected))
    XCTAssertFalse(ConnectionNotice.isSyncing(isOnline: true, isCatchingUp: false, connection: nil))
    // Offline the banner speaks; a line would promise messages that can't come.
    XCTAssertFalse(ConnectionNotice.isSyncing(isOnline: false, isCatchingUp: true, connection: .connecting))
  }
}
