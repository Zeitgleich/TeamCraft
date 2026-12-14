import XCTest

@testable import TeamCraft

/// The wait on the encryption failure banner (#1624): whole minutes rounded up, "Try again" once
/// it passed, the same numbers as Android's `EncryptionRetryTest`.
final class CallEncryptionRetryTests: XCTestCase {
  func testTheWaitIsInWholeMinutesRoundedUp() {
    XCTAssertEqual(CallEncryptionRetry.minutesLeft(retryAfterSecs: 300, elapsed: .zero), 5)
    XCTAssertEqual(CallEncryptionRetry.minutesLeft(retryAfterSecs: 300, elapsed: .seconds(1)), 5)
    XCTAssertEqual(CallEncryptionRetry.minutesLeft(retryAfterSecs: 300, elapsed: .seconds(60)), 4)
    XCTAssertEqual(CallEncryptionRetry.minutesLeft(retryAfterSecs: 300, elapsed: .milliseconds(299_999)), 1)
    XCTAssertEqual(CallEncryptionRetry.minutesLeft(retryAfterSecs: 61, elapsed: .zero), 2)
  }

  func testTheWaitEndsAtZero() {
    XCTAssertEqual(CallEncryptionRetry.minutesLeft(retryAfterSecs: 300, elapsed: .seconds(300)), 0)
    XCTAssertEqual(CallEncryptionRetry.minutesLeft(retryAfterSecs: 300, elapsed: .seconds(900)), 0)
    XCTAssertEqual(CallEncryptionRetry.minutesLeft(retryAfterSecs: 0, elapsed: .zero), 0)
  }

  func testTheTimerWakesWhenTheMinutesGoDown() {
    XCTAssertEqual(CallEncryptionRetry.untilNextMinute(retryAfterSecs: 300, elapsed: .zero), .seconds(60))
    XCTAssertEqual(CallEncryptionRetry.untilNextMinute(retryAfterSecs: 300, elapsed: .seconds(30)), .seconds(30))
    XCTAssertEqual(CallEncryptionRetry.untilNextMinute(retryAfterSecs: 90, elapsed: .zero), .seconds(30))
    XCTAssertEqual(CallEncryptionRetry.untilNextMinute(retryAfterSecs: 300, elapsed: .seconds(300)), .zero)
  }

  func testTryAgainIsDisabledUntilTheWaitHasPassed() {
    XCTAssertFalse(CallEncryptionRetry.canRetry(minutesLeft: 5))
    XCTAssertFalse(CallEncryptionRetry.canRetry(minutesLeft: 1))
    XCTAssertTrue(CallEncryptionRetry.canRetry(minutesLeft: 0))
  }
}
