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
    let feed = PagedFeed(firstPage: 200, pageBack: 100) { maybeOldest, older in
      reads.append(Read(maybeOldestId: maybeOldest?.id, older: older))
      return self.page("5")
    }
    _ = await feed.reread()
    XCTAssertEqual(reads, [Read(maybeOldestId: nil, older: 200)])
  }

  func testRereadsKeepTheOldestRowShown() async {
    var reads: [Read] = []
    let feed = PagedFeed(firstPage: 200, pageBack: 100) { maybeOldest, older in
      reads.append(Read(maybeOldestId: maybeOldest?.id, older: older))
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
    let feed = PagedFeed(firstPage: 2, pageBack: 2) { maybeOldest, older in
      reads.append(Read(maybeOldestId: maybeOldest?.id, older: older))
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
    let feed = PagedFeed(firstPage: 2, pageBack: 2) { maybeOldest, older in
      reads.append(Read(maybeOldestId: maybeOldest?.id, older: older))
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
    let feed = PagedFeed(firstPage: 2, pageBack: 2) { maybeOldest, older in
      reads.append(Read(maybeOldestId: maybeOldest?.id, older: older))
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
    let feed = PagedFeed(firstPage: 2, pageBack: 2) { maybeOldest, older in
      reads.append(Read(maybeOldestId: maybeOldest?.id, older: older))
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
    let feed = PagedFeed(firstPage: 200, pageBack: 100) { maybeOldest, older in
      reads.append(Read(maybeOldestId: maybeOldest?.id, older: older))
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
    let feed = PagedFeed(firstPage: 200, pageBack: 100) { maybeOldest, older in
      reads.append(Read(maybeOldestId: maybeOldest?.id, older: older))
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
    let feed = PagedFeed(firstPage: 200, pageBack: 100, sleep: { _ in }) { _, _ in
      reads += 1
      return reads < 3 ? nil : self.page("5")
    }
    let page = await feed.reread(retries: 4)
    XCTAssertEqual(page?.messages.map(\.id), ["5"])
    XCTAssertEqual(reads, 3)
  }

  func testRetriesEndAfterTheLimit() async {
    var reads = 0
    let feed = PagedFeed(firstPage: 200, pageBack: 100, sleep: { _ in }) { _, _ in
      reads += 1
      return nil
    }
    let page = await feed.reread(retries: 2)
    XCTAssertNil(page)
    XCTAssertEqual(reads, 3)
  }

  func testARereadWithoutRetriesReadsOnce() async {
    var reads = 0
    let feed = PagedFeed(firstPage: 200, pageBack: 100, sleep: { _ in }) { _, _ in
      reads += 1
      return nil
    }
    _ = await feed.reread()
    XCTAssertEqual(reads, 1)
  }

  /// A link to a message older than the first page: one read reaches it, later rereads keep the
  /// rows down to it.
  func testReachingAMessageReadsDownToItAndRereadsKeepIt() async {
    var reads: [Read] = []
    var reaches: [Read] = []
    let feed = PagedFeed(
      firstPage: 2, pageBack: 2,
      reach: { messageId, older in
        reaches.append(Read(maybeOldestId: messageId, older: older))
        return self.page(["1", "2", "3", "4", "5", "6"])
      },
      read: { maybeOldest, older in
        reads.append(Read(maybeOldestId: maybeOldest?.id, older: older))
        return self.page(["1", "2", "3", "4", "5", "6"])
      })
    feed.isAtNewest = false
    let reached = await feed.reach("3")
    _ = await feed.reread()
    XCTAssertEqual(reached?.messages.count, 6)
    XCTAssertEqual(reaches, [Read(maybeOldestId: "3", older: 2)])
    XCTAssertEqual(reads, [Read(maybeOldestId: "1", older: 0)])
  }

  /// A message that is no feed row reaches nothing; the next reread is the newest page.
  func testAMessageThatIsNoRowReachesNothing() async {
    var reads: [Read] = []
    let feed = PagedFeed(
      firstPage: 2, pageBack: 2, reach: { _, _ in nil },
      read: { maybeOldest, older in
        reads.append(Read(maybeOldestId: maybeOldest?.id, older: older))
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
