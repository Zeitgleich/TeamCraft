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
