import XCTest

@testable import TeamCraft

/// #2179: the store closes once the app is in the background with nothing using it, and only the
/// foreground or a background job with time left opens it again.
final class SuspensionGateTests: XCTestCase {
  func testTheStoreClosesInTheBackgroundOnceTheLastJobEnded() {
    var gate = SuspensionGate()
    XCTAssertFalse(gate.shouldSuspend(isInBackground: false, hasActiveCall: false))
    gate.jobStarted()
    gate.jobStarted()
    XCTAssertFalse(gate.shouldSuspend(isInBackground: true, hasActiveCall: false))
    gate.jobEnded()
    XCTAssertFalse(gate.shouldSuspend(isInBackground: true, hasActiveCall: false))
    gate.jobEnded()
    XCTAssertTrue(gate.shouldSuspend(isInBackground: true, hasActiveCall: false))
    // An extra end never counts below zero.
    gate.jobEnded()
    gate.jobStarted()
    XCTAssertFalse(gate.shouldSuspend(isInBackground: true, hasActiveCall: false))
  }

  func testACallKeepsTheStoreOpen() {
    let gate = SuspensionGate()
    XCTAssertFalse(gate.shouldSuspend(isInBackground: true, hasActiveCall: true))
  }

  func testOnlyTheForegroundOrAJobOpensTheStoreAgain() {
    var gate = SuspensionGate()
    gate.storeSuspended()
    XCTAssertTrue(gate.isStoreSuspended)
    // A screen reading in the background.
    XCTAssertFalse(gate.mayResume(isInBackground: true))
    XCTAssertTrue(gate.mayResume(isInBackground: false))
    gate.jobStarted()
    XCTAssertTrue(gate.mayResume(isInBackground: true))
    gate.storeResumed()
    XCTAssertFalse(gate.isStoreSuspended)
  }

  func testAJobWhoseTimeRanOutNeverOpensTheStoreAgain() {
    var gate = SuspensionGate()
    gate.jobStarted()
    gate.timeExpired()
    gate.storeSuspended()
    XCTAssertFalse(gate.mayResume(isInBackground: true))
    XCTAssertTrue(gate.mayResume(isInBackground: false))
    // A new job brings new time.
    gate.jobStarted()
    XCTAssertTrue(gate.mayResume(isInBackground: true))
  }

  /// The foreground came back while the store closed: its resume found the store still open and
  /// marked it resumed, then the suspension closed it. The end of the suspension says it is closed
  /// again, and the foreground opens it, instead of every read failing until the app is killed.
  func testAResumeDuringTheSuspensionDoesNotLeaveTheStoreClosedForGood() {
    var gate = SuspensionGate()
    gate.storeSuspended()
    // The foreground's resume, while `TeamCraft.suspend` still runs.
    gate.storeResumed()
    XCTAssertFalse(gate.isStoreSuspended)
    // `TeamCraft.suspend` returns in the foreground.
    XCTAssertTrue(gate.suspendEnded(isInBackground: false))
    XCTAssertTrue(gate.isStoreSuspended)
    XCTAssertTrue(gate.mayResume(isInBackground: false))
  }

  func testASuspensionThatEndsInTheBackgroundStaysClosed() {
    var gate = SuspensionGate()
    gate.storeSuspended()
    XCTAssertFalse(gate.suspendEnded(isInBackground: true))
    XCTAssertTrue(gate.isStoreSuspended)
    XCTAssertFalse(gate.mayResume(isInBackground: true))
  }
}
