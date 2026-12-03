import XCTest

@testable import TeamCraft

/// A screen reads again only after a change that concerns its scope (#2533): a busy channel
/// elsewhere made the open conversation read everything on every change. One look at the core per
/// change tells what moved; every scope's revision is a lookup in the app's ledger.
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

  // MARK: The ledger

  func testAConversationsMoveMovesOnlyIt() {
    var ledger = ChangeLedger()
    ledger.note(moves(at: 1, isShared: true))
    let before = revisions(ledger)
    ledger.note(moves(at: 2, "a"))
    XCTAssertNotEqual(ledger.revision(of: .conversation("a")), before.a)
    XCTAssertEqual(ledger.revision(of: .conversation("b")), before.b)
    XCTAssertEqual(ledger.revision(of: .shared), before.shared)
  }

  func testASharedMoveMovesEveryConversation() {
    var ledger = ChangeLedger()
    ledger.note(moves(at: 1, isShared: true))
    ledger.note(moves(at: 2, "a"))
    let before = revisions(ledger)
    ledger.note(moves(at: 3, isShared: true))
    let after = revisions(ledger)
    XCTAssertNotEqual(after.a, before.a)
    XCTAssertNotEqual(after.b, before.b)
    XCTAssertNotEqual(after.shared, before.shared)
  }

  func testALookThatCouldNotTellMovesEverythingAndKeepsWhereItAsked() {
    var ledger = ChangeLedger()
    ledger.note(moves(at: 5, isShared: true))
    let before = revisions(ledger)
    ledger.note(nil)
    let after = revisions(ledger)
    XCTAssertNotEqual(after.a, before.a)
    XCTAssertNotEqual(after.shared, before.shared)
    XCTAssertEqual(ledger.lastAt, 5)
  }

  func testTheNextLookAsksFromWhereTheLastOneStood() {
    var ledger = ChangeLedger()
    ledger.note(moves(at: 7, "a"))
    XCTAssertEqual(ledger.lastAt, 7)
  }

  func testSeveralConversationsMoveWithAnyOfThem() {
    var ledger = ChangeLedger()
    ledger.note(moves(at: 1, isShared: true))
    let scope = StoreScope.conversations(["a", "b"])
    let before = ledger.revision(of: scope)
    ledger.note(moves(at: 2, "c"))
    XCTAssertEqual(ledger.revision(of: scope), before)
    ledger.note(moves(at: 3, "b"))
    XCTAssertNotEqual(ledger.revision(of: scope), before)
  }

  func testPresenceMovesOnlyItsOwnScope() {
    var ledger = ChangeLedger()
    ledger.note(moves(at: 1, isShared: true))
    let before = revisions(ledger)
    let presence = ledger.revision(of: .presence)
    ledger.note(ViewMoves(at: 2, isShared: false, isPresence: true, conversationIds: []))
    XCTAssertNotEqual(ledger.revision(of: .presence), presence)
    XCTAssertEqual(revisions(ledger).a, before.a)
    XCTAssertEqual(revisions(ledger).shared, before.shared)
  }

  func testASharedMoveCoversPresence() {
    var ledger = ChangeLedger()
    ledger.note(moves(at: 1, isShared: true))
    let presence = ledger.revision(of: .presence)
    ledger.note(moves(at: 2, isShared: true))
    XCTAssertNotEqual(ledger.revision(of: .presence), presence)
  }

  func testTheAnyScopeHasNoRevision() {
    XCTAssertNil(ChangeLedger().revision(of: .any))
  }

  // MARK: One look per change

  func testEveryChangeLooksOnceFromTheLastAnswer() {
    let core = FakeLooks()
    let changes = StoreChanges(lookMoves: core.look)
    core.next = moves(at: 3, isShared: true)
    changes.changed()
    core.next = moves(at: 9, "a")
    changes.everythingChanged()
    XCTAssertEqual(core.sinces, [0, 3])
    XCTAssertEqual(changes.count, 2)
  }

  func testAChangeTheCoreCouldNotTellSaysSo() {
    let core = FakeLooks()
    let changes = StoreChanges(lookMoves: core.look)
    XCTAssertFalse(changes.changed())
    core.next = moves(at: 1, isShared: true)
    XCTAssertTrue(changes.changed())
  }

  func testTheSharedCountMovesOnlyWithTheSharedScope() {
    let core = FakeLooks()
    let changes = StoreChanges(lookMoves: core.look)
    core.next = moves(at: 1, isShared: true)
    changes.changed()
    let first = changes.sharedCount
    core.next = moves(at: 2, "a")
    changes.changed()
    XCTAssertEqual(changes.sharedCount, first)
    core.next = ViewMoves(at: 3, isShared: false, isPresence: true, conversationIds: [])
    changes.changed()
    XCTAssertEqual(changes.sharedCount, first)
    core.next = nil
    changes.changed()
    XCTAssertEqual(changes.sharedCount, first + 1)
    core.next = moves(at: 4)
    changes.everythingChanged()
    XCTAssertEqual(changes.sharedCount, first + 2)
  }

  // MARK: Passes

  func testTheFirstPassReadsEverything() async {
    let changes = StoreChanges(lookMoves: FakeLooks().look)
    let passes = PassRecorder()
    let task = passes.run(Self.conversation, on: changes)
    let first = await passes.next()
    XCTAssertEqual(first, .full)
    task.cancel()
  }

  func testAChangeElsewhereRunsTheQuickPass() async {
    let core = FakeLooks()
    let changes = StoreChanges(lookMoves: core.look)
    let passes = PassRecorder()
    let task = passes.run(Self.conversation, on: changes)
    _ = await passes.next()
    core.next = moves(at: 1, "elsewhere")
    changes.changed()
    let second = await passes.next()
    XCTAssertEqual(second, .quick)
    task.cancel()
  }

  func testAMoveOfTheConversationReadsEverythingAgain() async {
    let core = FakeLooks()
    let changes = StoreChanges(lookMoves: core.look)
    let passes = PassRecorder()
    let task = passes.run(Self.conversation, on: changes)
    _ = await passes.next()
    core.next = moves(at: 1, "c")
    changes.changed()
    let second = await passes.next()
    XCTAssertEqual(second, .full)
    task.cancel()
  }

  func testAChangeTheCoreCouldNotTellReadsEverything() async {
    let core = FakeLooks()
    let changes = StoreChanges(lookMoves: core.look)
    let passes = PassRecorder()
    let task = passes.run(Self.conversation, on: changes)
    _ = await passes.next()
    core.next = nil
    changes.changed()
    let second = await passes.next()
    XCTAssertEqual(second, .full)
    task.cancel()
  }

  func testAFailedPassReadsEverythingOnTheNextChange() async {
    let core = FakeLooks()
    let changes = StoreChanges(lookMoves: core.look)
    let passes = PassRecorder(failsFirst: true)
    let task = passes.run(Self.conversation, on: changes)
    _ = await passes.next()
    core.next = moves(at: 1, "elsewhere")
    changes.changed()
    let second = await passes.next()
    core.next = moves(at: 2, "elsewhere")
    changes.changed()
    let third = await passes.next()
    XCTAssertEqual([second, third], [.full, .quick])
    task.cancel()
  }

  func testEverythingChangedReadsEverythingThoughNothingMoved() async {
    let core = FakeLooks()
    let changes = StoreChanges(lookMoves: core.look)
    let passes = PassRecorder()
    let task = passes.run(Self.conversation, on: changes)
    _ = await passes.next()
    core.next = moves(at: 1)
    changes.everythingChanged()
    let second = await passes.next()
    XCTAssertEqual(second, .full)
    task.cancel()
  }

  func testAPresenceMoveRunsOnlyThePresencePass() async {
    let core = FakeLooks()
    let changes = StoreChanges(lookMoves: core.look)
    let passes = PassRecorder()
    let task = passes.run(Self.conversation, on: changes)
    _ = await passes.next()
    core.next = ViewMoves(at: 1, isShared: false, isPresence: true, conversationIds: [])
    changes.changed()
    let second = await passes.next()
    let third = await passes.next()
    core.next = moves(at: 2, "elsewhere")
    changes.changed()
    let fourth = await passes.next()
    XCTAssertEqual([second, third, fourth], [.presence, .quick, .quick])
    task.cancel()
  }

  func testAFullPassReadsPresenceToo() async {
    let core = FakeLooks()
    let changes = StoreChanges(lookMoves: core.look)
    let passes = PassRecorder()
    let task = passes.run(Self.conversation, on: changes)
    _ = await passes.next()
    core.next = moves(at: 1, isShared: true)
    changes.changed()
    let second = await passes.next()
    core.next = moves(at: 2, "elsewhere")
    changes.changed()
    let third = await passes.next()
    XCTAssertEqual([second, third], [.full, .quick])
    task.cancel()
  }

  func testTheAnyScopeReadsEverythingOnEveryChange() async {
    let core = FakeLooks()
    let changes = StoreChanges(lookMoves: core.look)
    let passes = PassRecorder()
    let task = passes.run(.any, on: changes)
    _ = await passes.next()
    core.next = moves(at: 1)
    changes.changed()
    let second = await passes.next()
    XCTAssertEqual(second, .full)
    task.cancel()
  }

  // MARK: Gated reads

  func testAGatedReadRunsOncePerRevision() async {
    let gated = GatedRead()
    var reads = 0
    _ = await gated.run(at: 1) {
      reads += 1
      return true
    }?.value
    _ = await gated.run(at: 1) {
      reads += 1
      return true
    }?.value
    _ = await gated.run(at: 2) {
      reads += 1
      return true
    }?.value
    XCTAssertEqual(reads, 2)
  }

  func testAFailedGatedReadRunsAgain() async {
    let gated = GatedRead()
    var reads = 0
    _ = await gated.run(at: 1) {
      reads += 1
      return false
    }?.value
    _ = await gated.run(at: 1) {
      reads += 1
      return true
    }?.value
    XCTAssertEqual(reads, 2)
  }

  // MARK: Helpers

  private func moves(at: UInt64, isShared: Bool = false, _ conversationIds: String...) -> ViewMoves {
    ViewMoves(at: at, isShared: isShared, conversationIds: conversationIds)
  }

  private func revisions(_ ledger: ChangeLedger) -> (a: UInt64?, b: UInt64?, shared: UInt64?) {
    (ledger.revision(of: .conversation("a")), ledger.revision(of: .conversation("b")), ledger.revision(of: .shared))
  }
}

/// The open core's ledger as a test sets it: what the next look answers (`nil`: it can't tell),
/// and where each look asked from.
@MainActor
private final class FakeLooks {
  var next: ViewMoves?
  private(set) var sinces: [UInt64] = []

  func look(_ since: UInt64) -> ViewMoves? {
    sinces.append(since)
    return next
  }
}

/// Runs passes and hands out which ran, one at a time, as they end.
@MainActor
private final class PassRecorder {
  enum Pass: Equatable {
    case full, presence, quick
  }

  private var isFailing: Bool
  private var ended: [Pass] = []
  private var maybeWaiting: CheckedContinuation<Pass, Never>?

  init(failsFirst: Bool = false) { isFailing = failsFirst }

  func run(_ scope: StoreScope, on changes: StoreChanges) -> Task<Void, Never> {
    Task { @MainActor in
      await changes.runPasses(
        scope, quickPass: { self.end(.quick) },
        presencePass: {
          self.end(.presence)
          return true
        }
      ) {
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
