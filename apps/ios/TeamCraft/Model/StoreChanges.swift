import Foundation
import Observation

/// The store's changes by what they concern (issue #2533): the app's one way to follow them.
///
/// Every screen read everything it shows again on every change of the store, whichever
/// conversation changed: a busy channel elsewhere (a log channel taking 30 messages a second) made
/// the open conversation run about fifteen reads of the core per change. The core numbers its
/// writes per conversation and for what every screen may read (`conversationRevision`,
/// `sharedRevision`: cheap getters over memory that never wait), and a screen reads again only once
/// the number of its scope moved:
///
/// - `runPasses` and `follow`: a screen's reads, at once and after each change of its scope.
/// - `sharedCount`: a key for `.task(id:)` of views that read only the shared scope (a custom
///   emoji, a sticker), so a row of a list runs no loop of its own.
/// - `count`: every change (`AppModel.changeCount`), for what no number covers.
@MainActor
@Observable
final class StoreChanges {
  /// Counts every change: the `any` scope.
  private(set) var count = 0
  /// Counts the changes after which the shared scope moved, or the core couldn't tell.
  private(set) var sharedCount = 0

  /// Reads the open core's numbers of a scope; `nil` when no core is open or it can't tell now.
  @ObservationIgnored private let coreRevision: @MainActor (StoreScope) -> StoreRevision?
  @ObservationIgnored private var sharedGate = RevisionGate<StoreRevision>()
  @ObservationIgnored private var everything = 0
  /// The running passes' wake-ups, by subscription.
  @ObservationIgnored private var wakeUps: [UUID: AsyncStream<Void>.Continuation] = [:]

  init(coreRevision: @escaping @MainActor (StoreScope) -> StoreRevision?) {
    self.coreRevision = coreRevision
  }

  /// The core reported a change (once per burst, `ChangeCoalescer`).
  func changed() {
    count += 1
    let maybeShared = revision(of: .shared)
    if sharedGate.isMoved(maybeShared) { sharedCount += 1 }
    sharedGate.passed(at: maybeShared, isRead: true)
    for wakeUp in wakeUps.values { wakeUp.yield(()) }
  }

  /// Every screen reads again, though the core numbered no write: a time they show passed (a poll's
  /// closing, #205), or the other process committed to the store (the notification extension).
  func everythingChanged() {
    everything += 1
    changed()
  }

  /// A screen's passes over `scope`, one after the other, until the calling task ends: `fullPass`
  /// at once and after each change that moved the scope (or that the core can't tell), `quickPass`
  /// after the other changes, for what lives outside the store. A change during a pass is read
  /// after it, once however many came. The revision is taken before `fullPass` reads; one that
  /// returns `false` (a read failed) keeps nothing, so the next change reads in full again.
  func runPasses(
    _ scope: StoreScope,
    quickPass: @MainActor () async -> Void = {},
    fullPass: @MainActor () async -> Bool
  ) async {
    var gate = RevisionGate<StoreRevision>()
    for await _ in wakeUpStream() {
      let maybeRevision = revision(of: scope)
      guard gate.isMoved(maybeRevision) else {
        await quickPass()
        continue
      }
      let isRead = await fullPass()
      gate.passed(at: maybeRevision, isRead: isRead)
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

  private func revision(of scope: StoreScope) -> StoreRevision? {
    guard scope != .any, var revision = coreRevision(scope) else { return nil }
    revision.everything = everything
    return revision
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
  /// What one conversation's screen reads: its own messages and records, and the shared ones.
  case conversation(String)
}

/// Where a scope stood, as the core numbers its writes (`TeamCraft.conversationRevision`). Equal
/// values: nothing the scope's screen reads was written in between.
struct StoreRevision: Equatable {
  /// The conversation's own number; `nil` in the shared scope.
  var maybeConversation: UInt64?
  /// The number of what every screen may read.
  var shared: UInt64
  /// The app's count of changes no number of the core's covers (`StoreChanges.everythingChanged`).
  var everything = 0
}

/// The one gate of the scoped reads: whether a scope moved since the last read of all of it. A
/// revision the core can't tell (`nil`: it is opening or stopped) counts as moved, and a read that
/// failed keeps nothing, so the next change reads in full again.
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
