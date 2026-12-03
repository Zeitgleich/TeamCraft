import XCTest

@testable import TeamCraft

/// A screen reads again only after a change that concerns its scope (#2533): a busy channel
/// elsewhere made the open conversation read everything on every change.
@MainActor
final class StoreChangesTests: XCTestCase {
  private static let conversation = StoreScope.conversation("c")

  // MARK: The gate

  func testAnUnknownRevisionCountsAsMoved() {
    var gate = RevisionGate<Int>()
    XCTAssertTrue(gate.isMoved(nil))
    gate.passed(at: 1, isRead: true)
    XCTAssertTrue(gate.isMoved(nil))
  }

  func testTheSameRevisionDidNotMove() {
    var gate = RevisionGate<Int>()
    XCTAssertTrue(gate.isMoved(1))
    gate.passed(at: 1, isRead: true)
    XCTAssertFalse(gate.isMoved(1))
    XCTAssertTrue(gate.isMoved(2))
  }

  func testAFailedReadKeepsNothing() {
    var gate = RevisionGate<Int>()
    gate.passed(at: 1, isRead: true)
    gate.passed(at: 2, isRead: false)
    XCTAssertTrue(gate.isMoved(1))
    XCTAssertTrue(gate.isMoved(2))
  }

  func testARevisionTheCoreCannotTellIsNotKept() {
    var gate = RevisionGate<Int>()
    gate.passed(at: nil, isRead: true)
    XCTAssertTrue(gate.isMoved(1))
  }

  // MARK: Passes

  func testTheFirstPassReadsEverything() async {
    let core = FakeRevisions(revision: revision(1))
    let changes = StoreChanges(coreRevision: core.revision)
    let passes = PassRecorder()
    let task = passes.run(Self.conversation, on: changes)
    let first = await passes.next()
    XCTAssertEqual(first, .full)
    task.cancel()
  }

  func testAChangeElsewhereRunsTheQuickPass() async {
    let core = FakeRevisions(revision: revision(1))
    let changes = StoreChanges(coreRevision: core.revision)
    let passes = PassRecorder()
    let task = passes.run(Self.conversation, on: changes)
    _ = await passes.next()
    changes.changed()
    let second = await passes.next()
    XCTAssertEqual(second, .quick)
    task.cancel()
  }

  func testAMovedRevisionReadsEverythingAgain() async {
    let core = FakeRevisions(revision: revision(1))
    let changes = StoreChanges(coreRevision: core.revision)
    let passes = PassRecorder()
    let task = passes.run(Self.conversation, on: changes)
    _ = await passes.next()
    core.maybeRevision = revision(2)
    changes.changed()
    let second = await passes.next()
    XCTAssertEqual(second, .full)
    task.cancel()
  }

  func testARevisionTheCoreCannotTellReadsEverything() async {
    let core = FakeRevisions(revision: revision(1))
    let changes = StoreChanges(coreRevision: core.revision)
    let passes = PassRecorder()
    let task = passes.run(Self.conversation, on: changes)
    _ = await passes.next()
    core.maybeRevision = nil
    changes.changed()
    let second = await passes.next()
    XCTAssertEqual(second, .full)
    task.cancel()
  }

  func testAFailedPassReadsEverythingOnTheNextChange() async {
    let core = FakeRevisions(revision: revision(1))
    let changes = StoreChanges(coreRevision: core.revision)
    let passes = PassRecorder(failsFirst: true)
    let task = passes.run(Self.conversation, on: changes)
    _ = await passes.next()
    changes.changed()
    let second = await passes.next()
    changes.changed()
    let third = await passes.next()
    XCTAssertEqual([second, third], [.full, .quick])
    task.cancel()
  }

  func testEverythingChangedReadsEverythingThoughNoNumberMoved() async {
    let core = FakeRevisions(revision: revision(1))
    let changes = StoreChanges(coreRevision: core.revision)
    let passes = PassRecorder()
    let task = passes.run(Self.conversation, on: changes)
    _ = await passes.next()
    changes.everythingChanged()
    let second = await passes.next()
    XCTAssertEqual(second, .full)
    task.cancel()
  }

  func testTheAnyScopeReadsEverythingOnEveryChange() async {
    let core = FakeRevisions(revision: revision(1))
    let changes = StoreChanges(coreRevision: core.revision)
    let passes = PassRecorder()
    let task = passes.run(.any, on: changes)
    _ = await passes.next()
    changes.changed()
    let second = await passes.next()
    XCTAssertEqual(second, .full)
    task.cancel()
  }

  // MARK: Counts

  func testEveryChangeIsCounted() {
    let core = FakeRevisions(revision: revision(1))
    let changes = StoreChanges(coreRevision: core.revision)
    changes.changed()
    changes.changed()
    XCTAssertEqual(changes.count, 2)
  }

  func testTheSharedCountMovesOnlyWithTheSharedNumber() {
    let core = FakeRevisions(revision: revision(1, shared: 10))
    let changes = StoreChanges(coreRevision: core.revision)
    changes.changed()
    let first = changes.sharedCount
    core.maybeRevision = revision(2, shared: 10)
    changes.changed()
    XCTAssertEqual(changes.sharedCount, first)
    core.maybeRevision = revision(2, shared: 11)
    changes.changed()
    XCTAssertEqual(changes.sharedCount, first + 1)
  }

  func testTheSharedCountMovesWhenTheCoreCannotTell() {
    let core = FakeRevisions(revision: nil)
    let changes = StoreChanges(coreRevision: core.revision)
    changes.changed()
    changes.changed()
    XCTAssertEqual(changes.sharedCount, 2)
  }

  func testEverythingChangedMovesTheSharedCount() {
    let core = FakeRevisions(revision: revision(1))
    let changes = StoreChanges(coreRevision: core.revision)
    changes.changed()
    changes.everythingChanged()
    XCTAssertEqual(changes.sharedCount, 2)
    XCTAssertEqual(changes.count, 2)
  }

  private func revision(_ conversation: UInt64, shared: UInt64 = 1) -> StoreRevision {
    StoreRevision(maybeConversation: conversation, shared: shared)
  }
}

/// The open core's numbers, as a test sets them: the conversation's for every conversation scope.
@MainActor
private final class FakeRevisions {
  var maybeRevision: StoreRevision?

  init(revision: StoreRevision?) { maybeRevision = revision }

  func revision(_ scope: StoreScope) -> StoreRevision? {
    guard let revision = maybeRevision else { return nil }
    switch scope {
    case .any: return nil
    case .shared: return StoreRevision(maybeConversation: nil, shared: revision.shared)
    case .conversation: return revision
    }
  }
}

/// Runs passes and hands out which ran, one at a time, as they end.
@MainActor
private final class PassRecorder {
  enum Pass: Equatable {
    case full, quick
  }

  private var isFailing: Bool
  private var ended: [Pass] = []
  private var maybeWaiting: CheckedContinuation<Pass, Never>?

  init(failsFirst: Bool = false) { isFailing = failsFirst }

  func run(_ scope: StoreScope, on changes: StoreChanges) -> Task<Void, Never> {
    Task { @MainActor in
      await changes.runPasses(scope, quickPass: { self.end(.quick) }) {
        let isRead = !self.isFailing
        self.isFailing = false
        self.end(.full)
        return isRead
      }
    }
  }

  /// The next pass that ends, or the one that ended already.
  func next() async -> Pass {
    if !ended.isEmpty { return ended.removeFirst() }
    return await withCheckedContinuation { maybeWaiting = $0 }
  }

  private func end(_ pass: Pass) {
    if let waiting = maybeWaiting {
      maybeWaiting = nil
      waiting.resume(returning: pass)
    } else {
      ended.append(pass)
    }
  }
}
