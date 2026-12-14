import XCTest

@testable import TeamCraft

@MainActor
final class PagedFeedTests: XCTestCase {
  private struct Read: Equatable {
    let maybeOldestId: String?
    let older: UInt32
  }

  func testTheFirstReadAsksForTheNewestPage() async {
    var reads: [Read] = []
    let feed = PagedFeed(firstPage: 200, pageBack: 100) { asked in
      reads.append(Read(maybeOldestId: asked.maybeOldest?.id, older: asked.older))
      return self.page("5")
    }
    _ = await feed.reread()
    XCTAssertEqual(reads, [Read(maybeOldestId: nil, older: 200)])
  }

  func testRereadsKeepTheOldestRowShown() async {
    var reads: [Read] = []
    let feed = PagedFeed(firstPage: 200, pageBack: 100) { asked in
      reads.append(Read(maybeOldestId: asked.maybeOldest?.id, older: asked.older))
      return self.page("5", "6")
    }
    _ = await feed.reread()
    _ = await feed.reread()
    XCTAssertEqual(reads, [Read(maybeOldestId: nil, older: 200), Read(maybeOldestId: "5", older: 0)])
  }

  /// A busy channel left open (#2533): at the newest messages a reread grows with arrivals only
  /// until a page more came, then it is the newest window again.
  func testAtTheNewestAPageOfArrivalsReadsTheNewestWindowAgain() async {
    var reads: [Read] = []
    var shown = ["1", "2"]
    let feed = PagedFeed(firstPage: 2, pageBack: 2) { asked in
      reads.append(Read(maybeOldestId: asked.maybeOldest?.id, older: asked.older))
      return self.page(shown)
    }
    _ = await feed.reread()
    shown = ["1", "2", "3"]
    _ = await feed.reread()
    shown = ["1", "2", "3", "4"]
    _ = await feed.reread()
    shown = ["3", "4"]
    _ = await feed.reread()
    _ = await feed.reread()
    XCTAssertEqual(
      reads,
      [
        Read(maybeOldestId: nil, older: 2), Read(maybeOldestId: "1", older: 0), Read(maybeOldestId: "1", older: 0),
        Read(maybeOldestId: nil, older: 2), Read(maybeOldestId: "3", older: 0),
      ])
  }

  func testAwayFromTheNewestRereadsKeepTheOldestRowShown() async {
    var reads: [Read] = []
    let feed = PagedFeed(firstPage: 2, pageBack: 2) { asked in
      reads.append(Read(maybeOldestId: asked.maybeOldest?.id, older: asked.older))
      return self.page(["1", "2", "3", "4", "5", "6"])
    }
    _ = await feed.reread()
    feed.isAtNewest = false
    _ = await feed.reread()
    _ = await feed.reread()
    XCTAssertEqual(
      reads,
      [Read(maybeOldestId: nil, older: 2), Read(maybeOldestId: "1", older: 0), Read(maybeOldestId: "1", older: 0)])
  }

  func testBackAtTheNewestTheRowsPagedBackToGo() async {
    var reads: [Read] = []
    var shown = ["5", "6"]
    let feed = PagedFeed(firstPage: 2, pageBack: 2) { asked in
      reads.append(Read(maybeOldestId: asked.maybeOldest?.id, older: asked.older))
      return self.page(shown)
    }
    _ = await feed.reread()
    feed.isAtNewest = false
    shown = ["3", "4", "5", "6"]
    _ = await feed.older()
    _ = await feed.reread()
    feed.isAtNewest = true
    shown = ["5", "6"]
    _ = await feed.reread()
    XCTAssertEqual(
      reads,
      [
        Read(maybeOldestId: nil, older: 2), Read(maybeOldestId: "5", older: 2), Read(maybeOldestId: "3", older: 0),
        Read(maybeOldestId: nil, older: 2),
      ])
  }

  /// A tall screen pages back at the newest messages to fill itself: rereads keep those rows.
  func testPagingBackAtTheNewestKeepsTheRowsPagedTo() async {
    var reads: [Read] = []
    var shown = ["5", "6"]
    let feed = PagedFeed(firstPage: 2, pageBack: 2) { asked in
      reads.append(Read(maybeOldestId: asked.maybeOldest?.id, older: asked.older))
      return self.page(shown)
    }
    _ = await feed.reread()
    shown = ["3", "4", "5", "6"]
    _ = await feed.older()
    _ = await feed.reread()
    XCTAssertEqual(
      reads,
      [Read(maybeOldestId: nil, older: 2), Read(maybeOldestId: "5", older: 2), Read(maybeOldestId: "3", older: 0)])
  }

  func testPagingBackStartsFromTheOldestRowAndMovesIt() async {
    var reads: [Read] = []
    var oldest = "5"
    let feed = PagedFeed(firstPage: 200, pageBack: 100) { asked in
      reads.append(Read(maybeOldestId: asked.maybeOldest?.id, older: asked.older))
      defer { oldest = "1" }
      return self.page(oldest)
    }
    _ = await feed.reread()
    _ = await feed.older()
    _ = await feed.reread()
    XCTAssertEqual(
      reads,
      [Read(maybeOldestId: nil, older: 200), Read(maybeOldestId: "5", older: 100), Read(maybeOldestId: "1", older: 0)])
  }

  func testAFailedReadKeepsTheAnchor() async {
    var reads: [Read] = []
    var fails = false
    let feed = PagedFeed(firstPage: 200, pageBack: 100) { asked in
      reads.append(Read(maybeOldestId: asked.maybeOldest?.id, older: asked.older))
      return fails ? nil : self.page("5")
    }
    _ = await feed.reread()
    fails = true
    _ = await feed.older()
    fails = false
    _ = await feed.reread()
    XCTAssertEqual(
      reads,
      [Read(maybeOldestId: nil, older: 200), Read(maybeOldestId: "5", older: 100), Read(maybeOldestId: "5", older: 0)])
  }

  func testAFailedRereadIsTriedAgain() async {
    var reads = 0
    let feed = PagedFeed(firstPage: 200, pageBack: 100, sleep: { _ in }) { _ in
      reads += 1
      return reads < 3 ? nil : self.page("5")
    }
    let page = await feed.reread(retries: 4)
    XCTAssertEqual(page?.messages.map(\.id), ["5"])
    XCTAssertEqual(reads, 3)
  }

  func testRetriesEndAfterTheLimit() async {
    var reads = 0
    let feed = PagedFeed(firstPage: 200, pageBack: 100, sleep: { _ in }) { _ in
      reads += 1
      return nil
    }
    let page = await feed.reread(retries: 2)
    XCTAssertNil(page)
    XCTAssertEqual(reads, 3)
  }

  func testARereadWithoutRetriesReadsOnce() async {
    var reads = 0
    let feed = PagedFeed(firstPage: 200, pageBack: 100, sleep: { _ in }) { _ in
      reads += 1
      return nil
    }
    _ = await feed.reread()
    XCTAssertEqual(reads, 1)
  }

  /// Issue #2618: a link far back reads a page on each side of it; rereads keep both ends of the
  /// window, whatever the list says of its end.
  func testReachingAMessageReadsTheWindowAroundItAndRereadsKeepIt() async {
    var reads: [FeedRead] = []
    var reaches: [String] = []
    let window = MessagePage(messages: ["1", "2", "3"].map(message), hasOlder: true, hasNewer: true, total: 3_000)
    let feed = PagedFeed(
      firstPage: 2, pageBack: 2, maxRows: 6,
      reach: { messageId, older, newer in
        reaches.append("\(messageId) \(older) \(newer)")
        return window
      },
      read: { asked in
        reads.append(asked)
        var next = window
        next.total = 3_004
        return next
      })
    let reached = await feed.reach("2")
    feed.isAtNewest = true
    _ = await feed.reread()
    XCTAssertEqual(reached, window)
    XCTAssertEqual(reaches, ["2 2 2"])
    XCTAssertEqual(
      reads,
      [FeedRead(maybeOldest: message("1"), older: 0, maybeNewest: message("3"), newer: 0, maxRows: 6)])
    XCTAssertTrue(feed.hasNewer)
    XCTAssertEqual(feed.arrivals, 4, "messages that came meanwhile are counted")
  }

  func testAWindowPagesForwardUntilItReachesTheNewest() async {
    var reads: [FeedRead] = []
    var next = MessagePage(messages: ["4", "5", "6"].map(message), hasOlder: true, hasNewer: true)
    let feed = PagedFeed(
      firstPage: 2, pageBack: 2, maxRows: 6, reach: { _, _, _ in next },
      read: { asked in
        reads.append(asked)
        return next
      })
    _ = await feed.reach("5")
    next = page("4", "9")
    _ = await feed.newer()
    XCTAssertEqual(
      reads.last, FeedRead(maybeOldest: message("4"), older: 0, maybeNewest: message("6"), newer: 2, maxRows: 6))
    XCTAssertFalse(feed.hasNewer)
    XCTAssertEqual(feed.arrivals, 0)
    let atNewest = await feed.newer()
    XCTAssertNil(atNewest, "at the newest there is nothing to page to")
  }

  func testTheJumpToTheNewestDropsTheWindow() async {
    var reads: [FeedRead] = []
    let feed = PagedFeed(
      firstPage: 2, pageBack: 2, maxRows: 6,
      reach: { _, _, _ in MessagePage(messages: ["5", "6"].map(self.message), hasOlder: true, hasNewer: true) },
      read: { asked in
        reads.append(asked)
        return self.page("90")
      })
    _ = await feed.reach("5")
    _ = await feed.toNewest()
    XCTAssertEqual(reads, [FeedRead(maybeOldest: nil, older: 2, maybeNewest: nil, newer: 0, maxRows: 6)])
    XCTAssertFalse(feed.hasNewer)
    XCTAssertTrue(feed.isAtNewest)
  }

  /// Paging back past the most rows, the core dropped the newest: the feed keeps that end now.
  func testPagingBackPastTheMostRowsTurnsTheTailIntoAWindow() async {
    var reads: [FeedRead] = []
    var next = page("5")
    let feed = PagedFeed(firstPage: 2, pageBack: 2, maxRows: 6) { asked in
      reads.append(asked)
      return next
    }
    _ = await feed.reread()
    next = MessagePage(messages: ["1", "2"].map(message), hasOlder: true, hasNewer: true)
    _ = await feed.older()
    _ = await feed.reread()
    XCTAssertEqual(
      reads.last, FeedRead(maybeOldest: message("1"), older: 0, maybeNewest: message("2"), newer: 0, maxRows: 6))
    XCTAssertTrue(feed.hasNewer)
  }

  /// A message that is no feed row reaches nothing; the next reread is the newest page.
  func testAMessageThatIsNoRowReachesNothing() async {
    var reads: [Read] = []
    let feed = PagedFeed(
      firstPage: 2, pageBack: 2, reach: { _, _, _ in nil },
      read: { asked in
        reads.append(Read(maybeOldestId: asked.maybeOldest?.id, older: asked.older))
        return self.page("5", "6")
      })
    let reached = await feed.reach("3")
    _ = await feed.reread()
    XCTAssertNil(reached)
    XCTAssertEqual(reads, [Read(maybeOldestId: nil, older: 2)])
  }

  private func page(_ ids: String...) -> MessagePage {
    page(ids)
  }

  private func page(_ ids: [String]) -> MessagePage {
    MessagePage(messages: ids.map(message), hasOlder: true)
  }

  private func message(_ id: String) -> Message {
    Message(id: id, conversationId: "c", authorId: "a", sentAtMs: Int64(id) ?? 0, body: "text \(id)", authorName: "Name a")
  }
}
