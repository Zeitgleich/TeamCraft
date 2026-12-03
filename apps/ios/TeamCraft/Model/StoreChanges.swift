import Foundation
import Observation

/// The store's changes by what they concern (issue #2533): the app's one way to follow them.
///
/// Every screen read everything it shows again on every change of the store, whichever
/// conversation changed: a busy channel elsewhere (a log channel taking 30 messages a second) made
/// the open conversation run about fifteen reads of the core per change. The core numbers its
/// writes per conversation and for what every screen may read. Once per change this looks at what
/// moved since the last look (`TeamCraft.viewMovesSince`, a getter over memory that never waits)
/// and notes it in a `ChangeLedger`; a scope's revision is then a lookup in memory, so the number of
/// screens following changes costs no further call into the core. A screen reads again only once
/// the revision of its scope moved:
///
/// - `runPasses` and `follow`: a screen's reads, at once and after each change of its scope.
/// - `sharedCount`: a key for `.task(id:)` of views that read only the shared scope (a custom
///   emoji, a sticker), so a row of a list runs no loop of its own.
/// - `count`: every change (`AppModel.changeCount`), for what no number covers.
/// - `revision(of:)`: for a read of the app model's own after a change (`GatedRead`).
@MainActor
@Observable
final class StoreChanges {
  /// Counts every change: the `any` scope.
  private(set) var count = 0
  /// Counts the changes after which the shared scope moved.
  private(set) var sharedCount = 0

  /// One look at the open core's ledger since a number (`TeamCraft.viewMovesSince`); `nil` when no
  /// core is open or it can't tell now (its engine stopped or opens again).
  @ObservationIgnored private let lookMoves: @MainActor (_ since: UInt64) -> ViewMoves?
  @ObservationIgnored private var ledger = ChangeLedger()
  /// The running passes' wake-ups, by subscription.
  @ObservationIgnored private var wakeUps: [UUID: AsyncStream<Void>.Continuation] = [:]

  init(lookMoves: @escaping @MainActor (_ since: UInt64) -> ViewMoves?) {
    self.lookMoves = lookMoves
  }

  /// The core reported a change (once per burst, `ChangeCoalescer`): one look at what moved, the
  /// only call into the core a change costs here. `false` when the core couldn't tell, which moves
  /// everything.
  @discardableResult
  func changed() -> Bool {
    note(isEverything: false)
  }

  /// Every screen reads again, though the core may have numbered no write: a time they show passed
  /// (a poll's closing, #205), the other process committed to the store (the notification
  /// extension), the app came back to the foreground.
  @discardableResult
  func everythingChanged() -> Bool {
    note(isEverything: true)
  }

  /// Where `scope` stands now, from the ledger; `nil` for `.any`, which moves with every change.
  func revision(of scope: StoreScope) -> UInt64? {
    ledger.revision(of: scope)
  }

  /// A screen's passes over `scope`, one after the other, until the calling task ends: `fullPass`
  /// at once and after each change that moved the scope; after the other changes `presencePass`
  /// when people's presence or custom status moved (a screen that shows them next to names reads
  /// only those; `fullPass` reads them too), then `quickPass`, for what lives outside the store. A
  /// change during a pass is read after it, once however many came. The revisions are taken before
  /// a pass reads; a pass that returns `false` (a read failed) keeps nothing, so the next change
  /// reads again.
  func runPasses(
    _ scope: StoreScope,
    quickPass: @MainActor () async -> Void = {},
    presencePass: @MainActor () async -> Bool = { true },
    fullPass: @MainActor () async -> Bool
  ) async {
    var gate = RevisionGate<UInt64>()
    var presenceGate = RevisionGate<UInt64>()
    for await _ in wakeUpStream() {
      let maybeRevision = revision(of: scope)
      let maybePresence = revision(of: .presence)
      if gate.isMoved(maybeRevision) {
        let isRead = await fullPass()
        gate.passed(at: maybeRevision, isRead: isRead)
        presenceGate.passed(at: maybePresence, isRead: isRead)
        continue
      }
      if presenceGate.isMoved(maybePresence) {
        let isRead = await presencePass()
        presenceGate.passed(at: maybePresence, isRead: isRead)
      }
      await quickPass()
    }
  }

  /// `read` at once and after each change that moved `scope`, for a screen whose reads keep what
  /// they show when they fail.
  func follow(_ scope: StoreScope, read: @MainActor () async -> Void) async {
    await runPasses(scope) {
      await read()
      return true
    }
  }

  // MARK: Private

  private func note(isEverything: Bool) -> Bool {
    count += 1
    let sharedBefore = ledger.revision(of: .shared)
    let maybeMoves = lookMoves(ledger.lastAt)
    ledger.note(maybeMoves)
    if isEverything { ledger.moveEverything() }
    if ledger.revision(of: .shared) != sharedBefore { sharedCount += 1 }
    for wakeUp in wakeUps.values { wakeUp.yield(()) }
    return maybeMoves != nil
  }

  /// One wake-up at once and one after the changes from now on: a pass still running when changes
  /// come gets one more after it, not one per change.
  private func wakeUpStream() -> AsyncStream<Void> {
    let id = UUID()
    return AsyncStream(bufferingPolicy: .bufferingNewest(1)) { continuation in
      wakeUps[id] = continuation
      continuation.onTermination = { [weak self] _ in
        Task { @MainActor in self?.wakeUps[id] = nil }
      }
      continuation.yield(())
    }
  }
}

/// What a screen follows of the store's changes (`StoreChanges`).
enum StoreScope: Hashable {
  /// Every change. Only for what the core doesn't number: the chat list and its unread counts,
  /// typing, calls and the connection, and lists across conversations.
  case any
  /// What every screen may read: people, spaces, the workspace, custom emoji and stickers.
  case shared
  /// People's presence and custom status, shown next to names; a move of the shared scope covers
  /// it. No other scope moves with it.
  case presence
  /// What one conversation's screen reads: its own messages and records, and the shared ones.
  case conversation(String)
  /// What a reader of several conversations reads: theirs, and the shared records (the scheduled
  /// messages' attention).
  case conversations(Set<String>)
}

/// What moved of the core's numbers since the last look (`TeamCraft.viewMovesSince`).
struct ViewMoves: Equatable {
  /// Where the core's ledger stood at this look: the next look asks from here.
  var at: UInt64
  /// What every screen may read moved; so does everything after the core opened again.
  var isShared: Bool
  /// People's presence or custom status moved.
  var isPresence = false
  /// The conversations whose own records or messages moved.
  var conversationIds: [String]
}

/// The app's copy of the core's change ledger, kept from one look per change (`StoreChanges`): a
/// revision per conversation that moved since the shared one last did, the shared one, and one of
/// people's presence. Each move takes a new number of its own, so a conversation's revision is its
/// own number, or the shared one where that is newer. A shared move forgets the conversations'
/// numbers (the shared one is newer than all of them), so the ledger holds only what moved since,
/// and moves presence too.
struct ChangeLedger {
  /// Where the core's ledger stood at the last look that told.
  private(set) var lastAt: UInt64 = 0
  private var lastMove: UInt64 = 0
  private var shared: UInt64 = 0
  private var presence: UInt64 = 0
  private var conversations: [String: UInt64] = [:]

  /// Notes one look; `nil` (the core couldn't tell) moves everything.
  mutating func note(_ maybeMoves: ViewMoves?) {
    guard let moves = maybeMoves else {
      moveEverything()
      return
    }
    lastAt = moves.at
    if moves.isShared {
      moveEverything()
      return
    }
    if moves.isPresence { presence = nextMove() }
    for conversationId in moves.conversationIds {
      conversations[conversationId] = nextMove()
    }
  }

  /// Every scope moved.
  mutating func moveEverything() {
    shared = nextMove()
    presence = shared
    conversations.removeAll(keepingCapacity: true)
  }

  /// Where `scope` stands; `nil` for `.any`.
  func revision(of scope: StoreScope) -> UInt64? {
    switch scope {
    case .any:
      return nil
    case .shared:
      return shared
    case .presence:
      return presence
    case .conversation(let conversationId):
      return conversations[conversationId] ?? shared
    case .conversations(let conversationIds):
      return conversationIds.reduce(shared) { newest, conversationId in
        max(newest, conversations[conversationId] ?? 0)
      }
    }
  }

  private mutating func nextMove() -> UInt64 {
    lastMove += 1
    return lastMove
  }
}

/// The one gate of the scoped reads: whether a scope moved since the last read of all of it. A
/// revision that isn't known (`nil`: the `any` scope) counts as moved, and a read that failed
/// keeps nothing, so the next change reads in full again.
struct RevisionGate<Revision: Equatable> {
  private var maybeRead: Revision?

  /// Whether a read at `maybeRevision` has to read everything again.
  func isMoved(_ maybeRevision: Revision?) -> Bool {
    guard let revision = maybeRevision, let read = maybeRead else { return true }
    return revision != read
  }

  /// A read of everything ended; `maybeRevision` was taken before it read, so a write that landed
  /// meanwhile moves the scope again. `isRead` false: a read failed, and nothing is kept.
  mutating func passed(at maybeRevision: Revision?, isRead: Bool) {
    maybeRead = isRead ? maybeRevision : nil
  }
}

/// A read of the app model's own that follows a scope from the change handler instead of a task of
/// its own (`AppModel.storeDidChange`): after a change it runs only once the scope moved since its
/// last read that worked. Reads may overlap when changes come faster than they end.
@MainActor
final class GatedRead {
  private var gate = RevisionGate<UInt64>()

  /// Runs `read` in a task when `revision` (taken now, before it reads) moved; a read that returns
  /// `false` keeps nothing, so the next change reads again. The task, or `nil` when nothing moved.
  @discardableResult
  func run(at revision: UInt64?, _ read: @escaping @MainActor () async -> Bool) -> Task<Void, Never>? {
    guard gate.isMoved(revision) else { return nil }
    gate.passed(at: revision, isRead: true)
    return Task { [weak self] in
      guard !(await read()) else { return }
      self?.gate.passed(at: nil, isRead: false)
    }
  }
}
