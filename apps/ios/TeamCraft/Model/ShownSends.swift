import Foundation

/// Messages the composer sent that the list shows before the core answered (#2532), as Android
/// (`core/ShownSends.kt`), desktop and web (#778) do: in the same frame as the tap, with the clock
/// of a message waiting to go out. The row has the ID the core's outbox message shows under (the
/// same client message ID, `pending_message_id` in Rust), so the core's row replaces it in place,
/// and its ticks follow.
///
/// Only plain text in the conversation: a reply's quote, files or a thread come with the core's
/// row, so those wait for it as before. A send the core refused takes its row back (`withdraw`);
/// the composer gets the text back.
///
/// Once the core has the message (`confirm`), every read of its list that began afterwards has its
/// row: under the pending ID, or already under the server's when the server took it before the
/// read. So such a read (`read`, `settle`) drops the shown row either way.
@MainActor
@Observable
final class ShownSends {
  /// How long a row the core never listed is shown.
  nonisolated static let maxShownMs: Int64 = 60_000
  /// The core's `PENDING_ID_BIT`: outbox messages carry it in their ID (`Message.isPending`).
  nonisolated static let pendingIdBit: UInt64 = 1 << 62

  /// The rows shown ahead of the core, by conversation.
  private(set) var all: [String: [Message]] = [:]
  @ObservationIgnored private var rows: [String: [Shown]] = [:]
  @ObservationIgnored private var reads: Int64 = 0
  @ObservationIgnored private let now: () -> Int64

  init(now: @escaping () -> Int64 = { Int64(Date().timeIntervalSince1970 * 1000) }) {
    self.now = now
  }

  func show(_ message: Message) {
    change { shown in
      var next = shown
      next[message.conversationId] =
        (shown[message.conversationId] ?? []).filter { $0.message.id != message.id } + [Shown(message: message)]
      return next
    }
  }

  /// The core has the message of the row `id`: the next read of its list shows it.
  func confirm(conversationId: String, id: String) {
    let after = reads
    change { shown in
      guard let before = shown[conversationId] else { return shown }
      var next = shown
      next[conversationId] = before.map { row in
        var row = row
        if row.message.id == id { row.maybeConfirmedAfter = after }
        return row
      }
      return next
    }
  }

  /// The core refused the send: its row goes.
  func withdraw(conversationId: String, id: String) {
    keep(conversationId) { $0.message.id != id }
  }

  /// A read of the core's list begins: what `settle` gets with its result.
  func read() -> Int64 {
    reads += 1
    return reads
  }

  /// The core's `tail` of the conversation, read as `read` said: rows it lists, and rows the core
  /// had before the read began, are its own now. A row the core never listed goes after
  /// `maxShownMs`.
  func settle(conversationId: String, tail: [Message], read: Int64) {
    let listed = Set(tail.map(\.id))
    let oldest = now() - Self.maxShownMs
    keep(conversationId) { row in
      let isRead = row.maybeConfirmedAfter.map { $0 < read } ?? false
      return !listed.contains(row.message.id) && !isRead && row.message.sentAtMs >= oldest
    }
  }

  /// The ID the core's outbox message shows under: the client ID's first eight bytes with the
  /// pending bit set (`pending_message_id`, teamcraft-client-api). `nil` for an ID that isn't 32
  /// hex digits.
  nonisolated static func pendingId(_ clientMessageId: String) -> String? {
    guard clientMessageId.count == 32, let high = UInt64(clientMessageId.prefix(16), radix: 16) else { return nil }
    return String((high & (pendingIdBit - 1)) | pendingIdBit)
  }

  /// The core's `tail` with the `shown` rows it doesn't list yet, newest last.
  nonisolated static func merged(_ tail: [Message], _ maybeShown: [Message]?) -> [Message] {
    guard let shown = maybeShown, !shown.isEmpty else { return tail }
    let listed = Set(tail.map(\.id))
    let ahead = shown.filter { !listed.contains($0.id) }
    return ahead.isEmpty ? tail : tail + ahead
  }

  private func keep(_ conversationId: String, _ isKept: (Shown) -> Bool) {
    change { shown in
      guard let before = shown[conversationId] else { return shown }
      let left = before.filter(isKept)
      guard left.count != before.count else { return shown }
      var next = shown
      next[conversationId] = left.isEmpty ? nil : left
      return next
    }
  }

  private func change(_ transform: ([String: [Shown]]) -> [String: [Shown]]) {
    let next = transform(rows)
    guard next != rows else { return }
    rows = next
    all = next.mapValues { $0.map(\.message) }
  }

  /// A shown row; `maybeConfirmedAfter`: the core had it once the reads up to this one began.
  private struct Shown: Equatable {
    let message: Message
    var maybeConfirmedAfter: Int64?
  }
}
