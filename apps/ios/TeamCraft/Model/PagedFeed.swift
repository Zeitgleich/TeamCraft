import Foundation

/// The part of a conversation a feed shows (issue #1058). A reread after a change reads the newest
/// messages down to the oldest one shown, so the rows the reader looks at stay and a new message is
/// added at the end (it eases in, #2005); `older()` adds the next older page. At the newest
/// messages (`isAtNewest`) that holds only until a page more arrived than the newest window: then
/// a reread is the newest window again. A busy channel left open (a log channel) made every reread
/// longer by each new message, until reading fell so far behind that new messages no longer showed
/// (#2533). Reads run one at a time: a reread that started before a page back can't drop that page
/// again.
@MainActor
final class PagedFeed {
  typealias Read = @MainActor (_ maybeOldest: Message?, _ older: UInt32) async -> MessagePage?
  /// The newest messages down to `older` messages before `messageId`, found however far back it is.
  typealias Reach = @MainActor (_ messageId: String, _ older: UInt32) async -> MessagePage?

  /// Whether the reader is at the newest messages (the list at its end), set by the screen as the
  /// list moves. Coming back to them lets a later reread drop the rows paged back to, which nobody
  /// looks at then.
  var isAtNewest = true {
    didSet {
      if isAtNewest && !oldValue { newestWindow = firstPage }
    }
  }

  private let firstPage: UInt32
  private let pageBack: UInt32
  private let read: Read
  private let reachRead: Reach
  private var maybeOldest: Message?
  /// How many messages the last read brought.
  private var shownCount = 0
  /// How many of the newest messages a reread at the newest end goes back to: the first page, or
  /// what paging back there read (a tall screen fills itself, a jump reaches its message).
  private var newestWindow: UInt32
  private var maybeLastRead: Task<MessagePage?, Never>?
  /// Waits between tries of a failed read (tests don't wait).
  private let sleep: @Sendable (Duration) async throws -> Void

  init(
    firstPage: UInt32 = 60, pageBack: UInt32 = 60,
    sleep: @escaping @Sendable (Duration) async throws -> Void = { try await Task.sleep(for: $0) },
    reach: @escaping Reach = { _, _ in nil },
    read: @escaping Read
  ) {
    self.firstPage = firstPage
    self.pageBack = pageBack
    self.newestWindow = firstPage
    self.sleep = sleep
    self.reachRead = reach
    self.read = read
  }

  /// The messages shown so far, read again (the newest `firstPage` before the first read). A failed
  /// read is tried again up to `retries` times, a little later each time (the store may be opening
  /// again after the background just now, #2206); not once the calling task is cancelled.
  func reread(retries: Int = 0) async -> MessagePage? {
    for attempt in 0...max(retries, 0) {
      if attempt > 0 {
        guard (try? await sleep(.milliseconds(250 * attempt))) != nil else { return nil }
      }
      if let page = await queue({ [self] in rereadRequest() }) { return page }
      if Task.isCancelled { return nil }
    }
    return nil
  }

  /// The messages shown so far and the next older page.
  func older() async -> MessagePage? {
    await queue { [self] in Request(maybeOldest: maybeOldest, older: pageBack, isPagingBack: true) }
  }

  /// The messages from the newest down to a page before `messageId`, however far back it is: a
  /// linked message older than what is shown is reached in one read, not page by page. Later
  /// rereads keep those rows. `nil` when the message is no row of the feed or the read failed.
  func reach(_ messageId: String) async -> MessagePage? {
    await queue { [self] in
      Request(maybeOldest: nil, older: pageBack, isPagingBack: true, maybeReachId: messageId)
    }
  }

  // MARK: Private

  /// One read: from `maybeOldest` (`nil`: the newest messages) and `older` messages before it.
  private struct Request {
    let maybeOldest: Message?
    let older: UInt32
    var isPagingBack = false
    /// The message the read reaches (`reach`); `maybeOldest` is unused then.
    var maybeReachId: String?
  }

  /// What a reread asks for, decided when it runs, after the reads queued before it.
  private func rereadRequest() -> Request {
    guard let oldest = maybeOldest else { return Request(maybeOldest: nil, older: firstPage) }
    if isAtNewest && shownCount >= Int(newestWindow) + Int(firstPage) {
      return Request(maybeOldest: nil, older: newestWindow)
    }
    return Request(maybeOldest: oldest, older: 0)
  }

  private func queue(_ request: @escaping @MainActor () -> Request) async -> MessagePage? {
    let maybePrevious = maybeLastRead
    let next = Task { [self] () -> MessagePage? in
      _ = await maybePrevious?.value
      let asked = request()
      // A failed read keeps the anchor; the next change or scroll asks again.
      let maybePage: MessagePage?
      if let reachId = asked.maybeReachId {
        maybePage = await reachRead(reachId, asked.older)
      } else {
        maybePage = await read(asked.maybeOldest, asked.older)
      }
      guard let page = maybePage else { return nil }
      maybeOldest = page.messages.first
      shownCount = page.messages.count
      if asked.isPagingBack { newestWindow = max(firstPage, UInt32(clamping: page.messages.count)) }
      return page
    }
    maybeLastRead = next
    return await next.value
  }
}
