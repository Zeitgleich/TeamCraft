import Foundation
import Observation

/// How the move of the local store to its new format gets on (store plan S4, docs/unread-model.md
/// §9): once after the update that brought SQLCipher, the first open copies the old store. The core
/// tells `StoreMoveRelay` on the thread that opens the store; `StoreMoveNotice` reads this on the
/// main actor. `nil` while nothing moves.
@MainActor
@Observable
final class StoreMoves {
  static let shared = StoreMoves()

  private(set) var shown: StoreMoveState?

  /// Tells the core the space for the app's important data before the store opens, so a move that
  /// can't fit says "Not enough storage" before it starts. The file system's own free space leaves
  /// out what iOS frees on demand; this counts it. Call it off the main thread.
  nonisolated static func reportFreeStorage() {
    let home = URL(fileURLWithPath: NSHomeDirectory(), isDirectory: true)
    guard
      let values = try? home.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey]),
      let freeBytes = values.volumeAvailableCapacityForImportantUsage,
      freeBytes >= 0
    else { return }
    setFreeStorageBytes(freeBytes: UInt64(freeBytes))
  }

  func show(_ state: StoreMoveState) {
    if case .done = state {
      shown = nil
    } else {
      shown = state
    }
  }
}

/// The core's listener: hands each state to the main queue in the order the core told them (a few
/// times a second at most).
final class StoreMoveRelay: StoreMoveListener, @unchecked Sendable {
  func onStoreMove(state: StoreMoveState) {
    DispatchQueue.main.async {
      MainActor.assumeIsolated { StoreMoves.shared.show(state) }
    }
  }
}
