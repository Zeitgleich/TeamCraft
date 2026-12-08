import Foundation

/// What the detail column of the chat list has put in (`DetailColumn`).
///
/// On a phone the column is pushed when a conversation is picked and popped on the way back. A
/// view put into the popped column is told that it appeared and, at once, that it disappeared, and
/// is never told that it appeared again when the column is pushed (iOS 18.5 and 26.2). For SwiftUI
/// it is gone while it is on screen: its tasks start cancelled and none starts after that. A
/// conversation opened that way stayed on its placeholders until a message was sent there, marked
/// nothing read and saved no draft (issue #2685). So new content waits until the column itself
/// says it appeared; what is in already stays in, also while the column is covered.
struct DetailMount<Key: Equatable>: Equatable {
  /// How long new content waits for the column to say it appeared, before it is put in anyway:
  /// a column that never says so must not stay empty.
  static var longestWait: TimeInterval { 0.6 }

  /// The column is on screen as far as it was told. A column that was told nothing yet counts as
  /// on screen: its content goes in as it always did.
  private(set) var isOnScreen = true
  /// What the content in the column was made for.
  private(set) var maybeMounted: Key?

  /// Whether the content for `key` is in the column now.
  func shows(_ key: Key) -> Bool {
    isOnScreen || maybeMounted == key
  }

  /// The column appeared: the content for `key` goes in.
  mutating func appeared(showing key: Key) {
    isOnScreen = true
    maybeMounted = key
  }

  /// The column disappeared (popped, or covered): what is in stays, new content waits.
  mutating func disappeared() {
    isOnScreen = false
  }

  /// The column is to show the content for `key`. `true` when that has to wait for the column to
  /// appear (`waitedOut` ends the wait).
  mutating func changed(to key: Key) -> Bool {
    guard isOnScreen else { return maybeMounted != key }
    maybeMounted = key
    return false
  }

  /// The content for `key` waited `longestWait` and the column still didn't say it appeared: it
  /// goes in.
  mutating func waitedOut(for key: Key) {
    if !isOnScreen { maybeMounted = key }
  }
}
