import Foundation

/// The part of a conversation a feed shows (issues #1058, #2618). A reread after a change reads the
/// newest messages down to the oldest one shown, so the rows the reader looks at stay and a new
/// message is added at the end (it eases in, #2005); `older()` adds the next older page. At the
/// newest messages (`isAtNewest`) that holds only until a page more arrived than the newest window:
/// then a reread is the newest window again. A busy channel left open (a log channel) made every
/// reread longer by each new message, until reading fell so far behind that new messages no longer
/// showed (#2533).
///
/// A jump far back (a search hit, a link, a reply's original) reads a window: a page on each side of
/// the message, whatever the distance (`reach`). While the window doesn't reach the newest messages
/// (`hasNewer`) a reread keeps both its ends, `newer()` pages forward, and new messages don't show
/// in it: they are counted (`arrivals`) for the jump to the newest (`toNewest()`). The window holds
/// at most `maxRows`: paging one way drops rows at the other end, so memory stays bounded however
/// far the reader scrolls. Reads run one at a time: a reread that started before a page can't drop
/// that page again.
@MainActor
final class PagedFeed {
  typealias Read = @MainActor (_ asked: FeedRead) async -> MessagePage?
  /// `older` messages before `messageId` and `newer` after it, found however far back it is.
  typealias Reach = @MainActor (_ messageId: String, _ older: UInt32, _ newer: UInt32) async -> MessagePage?

  /// Whether the reader is at the newest messages (the list at its end), set by the screen as the
  /// list moves. Coming back to them lets a later reread drop the rows paged back to, which nobody
  /// looks at then. The end of a window that doesn't reach the newest messages is not the newest.
  var isAtNewest = true {
    didSet {
      if isAtNewest && !oldValue { newestWindow = firstPage }
    }
  }

  /// The window doesn't reach the newest messages: it pages forward and offers the jump down.
  private(set) var hasNewer = false
  /// Messages that arrived after the window left the newest ones (deletions taken off).
  private(set) var arrivals = 0

  private let firstPage: UInt32
  private let pageBack: UInt32
  private let maxRows: UInt32
  private let read: Read
  private let reachRead: Reach
  private var maybeOldest: Message?
  private var maybeNewest: Message?
  /// How many messages the whole feed had when the window left the newest ones.
  private var maybeTotalAtLeaving: Int?
  /// How many messages the last read brought.
  private var shownCount = 0
  /// How many of the newest messages a reread at the newest end goes back to: the first page, or
  /// what paging back there read (a tall screen fills itself).
  private var newestWindow: UInt32
  private var maybeLastRead: Task<MessagePage?, Never>?
  /// Waits between tries of a failed read (tests don't wait).
  private let sleep: @Sendable (Duration) async throws -> Void

  init(
    firstPage: UInt32 = 60, pageBack: UInt32 = 60, maxRows: UInt32 = 360,
    sleep: @escaping @Sendable (Duration) async throws -> Void = { try await Task.sleep(for: $0) },
    reach: @escaping Reach = { _, _, _ in nil },
    read: @escaping Read
  ) {
    self.firstPage = firstPage
    self.pageBack = pageBack
    self.maxRows = maxRows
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
    await queue { [self] in
      Request(maybeOldest: maybeOldest, older: pageBack, maybeNewest: maybeNewest, isPagingBack: true)
    }
  }

  /// The window and the next newer page; `nil` at the newest messages, where there is none.
  func newer() async -> MessagePage? {
    await queue { [self] in
      guard let newest = maybeNewest else { return nil }
      return Request(maybeOldest: maybeOldest, older: 0, maybeNewest: newest, newer: pageBack)
    }
  }

  /// The window around `messageId` (a search hit, a link, a reply's original): a page on each side,
  /// however far back it is, so a jump reads two pages whatever the distance. Later rereads keep
  /// those rows. `nil` when the message is no row of the feed or the read failed; the rows shown
  /// stay then.
  func reach(_ messageId: String) async -> MessagePage? {
    await queue { [self] in Request(maybeOldest: nil, older: pageBack, newer: pageBack, maybeReachId: messageId) }
  }

  /// The newest page again, the window dropped: the jump to the newest messages.
  func toNewest() async -> MessagePage? {
    await queue { [self] in
      isAtNewest = true
      newestWindow = firstPage
      return Request(maybeOldest: nil, older: firstPage)
    }
  }

  // MARK: Private

  /// One read: from `maybeOldest` (`nil`: the newest messages) and `older` messages before it, to
  /// `maybeNewest` (`nil`: the newest messages) and `newer` after it.
  private struct Request {
    let maybeOldest: Message?
    let older: UInt32
    var maybeNewest: Message?
    var newer: UInt32 = 0
    var isPagingBack = false
    /// The message the read reaches (`reach`); the anchors are unused then.
    var maybeReachId: String?
  }

  /// What a reread asks for, decided when it runs, after the reads queued before it.
  private func rereadRequest() -> Request {
    guard let oldest = maybeOldest else { return Request(maybeOldest: nil, older: firstPage) }
    if let newest = maybeNewest { return Request(maybeOldest: oldest, older: 0, maybeNewest: newest) }
    if isAtNewest && shownCount >= Int(newestWindow) + Int(firstPage) {
      return Request(maybeOldest: nil, older: newestWindow)
    }
    return Request(maybeOldest: oldest, older: 0)
  }

  private func queue(_ request: @escaping @MainActor () -> Request?) async -> MessagePage? {
    let maybePrevious = maybeLastRead
    let next = Task { [self] () -> MessagePage? in
      _ = await maybePrevious?.value
      guard let asked = request() else { return nil }
      // A failed read keeps the anchors; the next change or scroll asks again.
      let maybePage: MessagePage?
      if let reachId = asked.maybeReachId {
        maybePage = await reachRead(reachId, asked.older, asked.newer)
      } else {
        maybePage = await read(
          FeedRead(
            maybeOldest: asked.maybeOldest, older: asked.older, maybeNewest: asked.maybeNewest, newer: asked.newer,
            maxRows: maxRows))
      }
      guard let page = maybePage else { return nil }
      keepEnds(page)
      if asked.maybeReachId != nil && (page.hasNewer || page.messages.count > Int(firstPage)) {
        // Away from the newest messages, until the list says it shows them.
        isAtNewest = false
      }
      if asked.isPagingBack && !page.hasNewer {
        newestWindow = max(firstPage, UInt32(clamping: page.messages.count))
      }
      return page
    }
    maybeLastRead = next
    return await next.value
  }

  private func keepEnds(_ page: MessagePage) {
    maybeOldest = page.messages.first
    maybeNewest = page.hasNewer ? page.messages.last : nil
    shownCount = page.messages.count
    hasNewer = maybeNewest != nil
    if !hasNewer {
      maybeTotalAtLeaving = nil
    } else if maybeTotalAtLeaving == nil {
      maybeTotalAtLeaving = page.total
    }
    arrivals = maybeTotalAtLeaving.map { max(0, page.total - $0) } ?? 0
  }
}

/// The rows a `PagedFeed` asks the core for (`FeedSpan` in Rust).
struct FeedRead: Equatable, Sendable {
  /// The oldest message shown; without it the newest `older` messages.
  var maybeOldest: Message?
  var older: UInt32
  /// The newest message shown while the window doesn't reach the newest; without it through them.
  var maybeNewest: Message?
  var newer: UInt32
  var maxRows: UInt32
}
