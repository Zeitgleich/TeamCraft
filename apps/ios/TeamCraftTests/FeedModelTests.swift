import XCTest

@testable import TeamCraft

private let conversationId = "4242"
private let place = ShownSends.Place(conversationId: conversationId)

/// Reading, paging and jumping without a screen or a core (#2887). The core is a list of messages
/// numbered from 1; `FakeHost` answers from it as the core would.
@MainActor
final class FeedModelTests: XCTestCase {
  // MARK: The first read

  func testTheFirstReadShowsTheNewestMessagesWithTheirNamesAndExtras() async {
    let host = FakeHost(count: 100)
    let feed = feed()
    XCTAssertTrue(feed.top.showsSkeleton)
    var shownWith: [String] = []

    let isRead = await feed.reload(conversation(), through: host) { shownWith = feed.laidOut.ids }

    XCTAssertTrue(isRead)
    XCTAssertEqual(feed.laidOut.ids, ids(41...100))
    XCTAssertEqual(shownWith, feed.laidOut.ids)
    XCTAssertEqual(Set(feed.extras.keys), Set(ids(41...100)))
    XCTAssertEqual(feed.displayNames, ["a": "Name a"])
    XCTAssertTrue(feed.hasLoadedMessages && feed.hasOlder)
    XCTAssertFalse(feed.hasNewer || feed.isWindowChange || feed.top.showsSkeleton)
  }

  /// One of them alone draws bubbles that change their height once the rest is here (#1425): at
  /// every moment something else may run, the rows shown have their extras and names.
  func testMessagesExtrasAndNamesShowTogether() async {
    let host = FakeHost(count: 100)
    let feed = feed()
    host.whileAsked = {
      XCTAssertEqual(feed.laidOut.ids, feed.messages.map(\.id))
      XCTAssertEqual(Set(feed.laidOut.ids), Set(feed.extras.keys))
      XCTAssertTrue(feed.laidOut.ids.isEmpty || !feed.displayNames.isEmpty)
      XCTAssertEqual(feed.hasLoadedMessages, !feed.laidOut.ids.isEmpty)
    }
    await reload(feed, host)
    await feed.loadOlder(through: host)
    _ = await feed.reach("5", through: host)
    host.count = 101
    await reload(feed, host)
    _ = await feed.showNewest(through: host)
    XCTAssertEqual(feed.laidOut.ids.last, "101")
  }

  func testAnUnreadConversationOpensAtItsFirstUnreadMessage() async {
    let host = FakeHost(count: 100)
    host.maybeFirstUnread = "90"
    let feed = feed()
    await reload(feed, host, unread: 11)
    XCTAssertEqual(feed.maybeFirstUnreadId, "90")
  }

  /// A pass keeps the conversation it started with: what the list says meanwhile is the next one's.
  func testAPassKeepsTheUnreadCountItStartedWith() async {
    let host = FakeHost(count: 100)
    host.maybeFirstUnread = "90"
    let feed = feed()
    var listed = conversation(unread: 11)
    host.whileAsked = { listed = self.conversation() }
    await feed.reload(listed, through: host, onShown: {})
    XCTAssertEqual(listed.unreadCount, 0)
    XCTAssertEqual(feed.maybeFirstUnreadId, "90")
  }

  /// Looked for once, as the conversation opened: later messages get no divider.
  func testMessagesThatArriveLaterGetNoUnreadDivider() async {
    let host = FakeHost(count: 100)
    host.maybeFirstUnread = "90"
    let feed = feed()
    await reload(feed, host)
    await reload(feed, host, unread: 11)
    XCTAssertNil(feed.maybeFirstUnreadId)
    XCTAssertEqual(host.firstUnreadReads, 0)
  }

  // MARK: Failed reads

  func testAFailedReadKeepsWhatIsShown() async {
    let host = FakeHost(count: 100)
    let feed = feed()
    await reload(feed, host)
    let shown = feed.laidOut
    let extras = feed.extras
    host.reads = []
    host.failsMessages = true
    host.count = 101

    let isRead = await feed.reload(conversation(), through: host) { XCTFail("nothing new shows") }

    XCTAssertFalse(isRead)
    XCTAssertEqual(host.reads.count, 5, "tried again four times")
    XCTAssertEqual(feed.laidOut, shown)
    XCTAssertEqual(feed.extras, extras)
  }

  func testAFailedReadOfTheExtrasKeepsThoseShownAndReadsAgain() async {
    let host = FakeHost(count: 100)
    let feed = feed()
    await reload(feed, host)
    let extras = feed.extras
    host.failsExtras = true
    let isRead = await feed.reload(conversation(), through: host, onShown: {})
    XCTAssertFalse(isRead)
    XCTAssertEqual(feed.extras, extras)
  }

  func testAReadThatBringsNothingNewKeepsTheRevision() async {
    let host = FakeHost(count: 100)
    let feed = feed()
    await reload(feed, host)
    let revision = feed.laidOut.revision
    await reload(feed, host)
    XCTAssertEqual(feed.laidOut.revision, revision)
  }

  // MARK: Paging

  func testNearTheOldestRowTheNextOlderPageLoads() async {
    let host = FakeHost(count: 200)
    let feed = feed()
    await reload(feed, host)
    look(feed, host, at: 170...180)
    await settle()
    XCTAssertEqual(feed.laidOut.ids, ids(141...200), "too far from the oldest")

    look(feed, host, at: 150...160)
    look(feed, host, at: 149...159)
    await settle()
    XCTAssertEqual(feed.laidOut.ids, ids(81...200), "one page, however often the rows change")
    XCTAssertEqual(Set(feed.extras.keys), Set(ids(81...200)))
    XCTAssertFalse(feed.isWindowChange)
  }

  func testAFailedPageKeepsTheRowsAndIsAskedForAgain() async {
    let host = FakeHost(count: 200)
    let feed = feed()
    await reload(feed, host)
    host.failsMessages = true
    await feed.loadOlder(through: host)
    XCTAssertEqual(feed.laidOut.ids, ids(141...200))
    host.failsMessages = false
    await feed.loadOlder(through: host)
    XCTAssertEqual(feed.laidOut.ids, ids(81...200))
  }

  func testWhereTheStoreEndsTheServerIsAskedOnce() async {
    let host = FakeHost(count: 10)
    host.olderHistory = .available
    let feed = feed()
    await reload(feed, host)
    look(feed, host, at: 1...10)
    await settle()
    XCTAssertEqual(host.actions, ["older"])
    XCTAssertEqual(feed.top.older, .loading)
    look(feed, host, at: 1...9)
    await settle()
    XCTAssertEqual(host.actions, ["older"])

    host.olderHistory = .failed
    await feed.quickPass(through: host)
    XCTAssertEqual(feed.top.older, .failed)
    await feed.loadOlder(through: host)
    XCTAssertEqual(host.actions, ["older", "older"], "\"Try again\"")
    host.olderHistory = .complete
    await feed.quickPass(through: host)
    XCTAssertEqual(feed.top.older, .none)
  }

  // MARK: A window away from the newest messages

  func testAJumpFarBackShowsTheWindowAroundTheMessage() async {
    let host = FakeHost(count: 1_000)
    let feed = feed()
    await reload(feed, host)
    let isReached = await feed.reach("300", through: host)
    XCTAssertTrue(isReached)
    XCTAssertEqual(feed.laidOut.ids, ids(240...360))
    XCTAssertTrue(feed.hasNewer && feed.hasOlder && feed.isWindowChange)
  }

  func testAMessageThatIsNoneOfTheConversationKeepsTheRows() async {
    let host = FakeHost(count: 100)
    let feed = feed()
    await reload(feed, host)
    let isReached = await feed.reach("5000", through: host)
    XCTAssertFalse(isReached)
    XCTAssertEqual(feed.laidOut.ids, ids(41...100))
  }

  func testALinkIsReachedOnceNotOnEveryChange() async {
    let host = FakeHost(count: 100)
    let feed = feed()
    await reload(feed, host)
    await feed.reachLink("5000", through: host)
    await feed.reachLink("5000", through: host)
    XCTAssertEqual(host.reached, ["5000"])
    await feed.reachLink("3", through: host)
    XCTAssertEqual(host.reached, ["5000", "3"])
    XCTAssertNotNil(feed.laidOut.positions["3"])
  }

  func testAWindowCountsNewMessagesAndPagesForwardToThem() async {
    let host = FakeHost(count: 1_000)
    let feed = feed()
    await reload(feed, host)
    _ = await feed.reach("900", through: host)
    host.count = 1_003
    await reload(feed, host)
    XCTAssertEqual(feed.laidOut.ids, ids(840...960), "a new message doesn't show in it")
    XCTAssertEqual(feed.arrivals, 3)

    look(feed, host, at: 945...955)
    await settle()
    XCTAssertEqual(feed.laidOut.ids, ids(840...1_003))
    XCTAssertFalse(feed.hasNewer)
    XCTAssertEqual(feed.arrivals, 0)
    XCTAssertTrue(feed.isWindowChange, "the newest row moved by paging")
    await reload(feed, host)
    XCTAssertFalse(feed.isWindowChange)
  }

  func testTheJumpToTheNewestLeavesTheWindow() async {
    let host = FakeHost(count: 1_000)
    let feed = feed()
    await reload(feed, host)
    _ = await feed.reach("300", through: host)
    host.failsMessages = true
    let isShownWhileFailing = await feed.showNewest(through: host)
    XCTAssertFalse(isShownWhileFailing)
    XCTAssertEqual(feed.laidOut.ids, ids(240...360))
    host.failsMessages = false
    let isShown = await feed.showNewest(through: host)
    XCTAssertTrue(isShown)
    XCTAssertEqual(feed.laidOut.ids, ids(941...1_000))
    XCTAssertFalse(feed.hasNewer)
  }

  // MARK: Sent messages

  func testAMessageSentFromAWindowShowsAtTheNewestOnly() async {
    let host = FakeHost(count: 1_000)
    let feed = feed()
    await reload(feed, host)
    _ = await feed.reach("300", through: host)
    let sent = sentRow()
    host.shownSends.show(sent)
    feed.rebuild(through: host)
    XCTAssertEqual(feed.laidOut.ids, ids(240...360))
    _ = await feed.showNewest(through: host)
    XCTAssertEqual(feed.laidOut.ids, ids(941...1_000) + [sent.message.id])
  }

  /// From the tap until the server has it: one row at any moment, always with its quote.
  func testASentMessageShowsOnceAndWithItsQuote() async {
    let host = FakeHost(count: 100)
    let feed = feed()
    await reload(feed, host)
    let sent = sentRow()
    let id = sent.message.id
    func check(line: UInt = #line) {
      XCTAssertEqual(feed.laidOut.ids, ids(41...100) + [id], line: line)
      let drawn = ShownSends.extras(id, core: feed.extras, shown: host.shownSends.all[place])
      XCTAssertEqual(drawn?.maybeReply?.maybeMessage, "77", line: line)
    }
    host.shownSends.show(sent)
    feed.rebuild(through: host)
    check()
    host.whileAsked = { check() }
    await reload(feed, host)
    check()

    // The core lists it, its extras come a read later.
    host.pending = [sent.message]
    host.shownSends.confirm(place: place, id: id)
    await reload(feed, host)
    check()
    host.pendingExtras = [id: sent.extras]
    await reload(feed, host)
    check()
    XCTAssertNil(host.shownSends.all[place], "the core's row took its place")

    // The server took it: the same message under the server's ID.
    host.whileAsked = {}
    host.pending = []
    host.count = 101
    await reload(feed, host)
    XCTAssertEqual(feed.laidOut.ids, ids(41...101))
  }

  /// The server took it before the next read: the core lists it under the server's ID.
  func testASentMessageTheServerTookAtOnceShowsOnce() async {
    let host = FakeHost(count: 100)
    let feed = feed()
    await reload(feed, host)
    let sent = sentRow()
    host.shownSends.show(sent)
    feed.rebuild(through: host)
    host.shownSends.confirm(place: place, id: sent.message.id)
    host.count = 101
    await reload(feed, host)
    XCTAssertEqual(feed.laidOut.ids, ids(41...101))
  }

  // MARK: Holes in the history

  func testAHoleNearTheScreenIsAskedForOnceUntilTheNextRead() async {
    let host = FakeHost(count: 100)
    host.gaps = [HistoryGap(after: "60", index: 20, status: .available)]
    let feed = feed()
    await reload(feed, host)
    look(feed, host, at: 75...85)
    await settle()
    XCTAssertEqual(host.actions, [], "at the end of a list that scrolls the catch-up reads it")

    feed.atBottomChanged(false)
    look(feed, host, at: 74...84)
    look(feed, host, at: 73...83)
    await settle()
    XCTAssertEqual(host.actions, ["gap 60 newer"])
    // The read that follows still has it: the rows on screen are near it, so it goes on.
    await reload(feed, host)
    await settle()
    XCTAssertEqual(host.actions, ["gap 60 newer", "gap 60 newer"])
  }

  func testAFailedHoleWaitsForTryAgain() async {
    let host = FakeHost(count: 100)
    let gap = HistoryGap(after: "80", index: 40, status: .failed)
    host.gaps = [gap]
    let feed = feed()
    await reload(feed, host)
    feed.atBottomChanged(false)
    look(feed, host, at: 70...79)
    await settle()
    XCTAssertEqual(host.actions, [])
    XCTAssertEqual(feed.laidOut.gaps["80"], gap)
    feed.retryGap(gap, through: host)
    await settle()
    XCTAssertEqual(host.actions, ["gap 80 older"], "from the side the reader is on")
  }

  // MARK: What shows with the messages

  func testTheNotifiedMessageShowsUntilTheStoreHasIt() async {
    let host = FakeHost(count: 100)
    host.notified = .success(notification("101"))
    let feed = feed()
    await reload(feed, host)
    XCTAssertEqual(feed.laidOut.ids.last, "101")
    // A failed read says nothing about it (#2374).
    host.notified = .failure(CancellationError())
    await feed.quickPass(through: host)
    XCTAssertEqual(feed.laidOut.ids.last, "101")
    host.notified = .success(nil)
    await feed.quickPass(through: host)
    XCTAssertEqual(feed.laidOut.ids.last, "100")
  }

  /// A change elsewhere in the store costs an open conversation no read (#2533).
  func testAQuickPassAsksForNothingThatIsNotUnderWay() async {
    let host = FakeHost(count: 100)
    let feed = feed()
    await reload(feed, host)
    host.whileAsked = { XCTFail("nothing to ask") }
    await feed.quickPass(through: host)
  }

  func testTheMessagesAreMarkedReadOnceTheyShow() async {
    let host = FakeHost(count: 100)
    let feed = feed()
    let unread = conversation(unread: 2)
    await feed.markRead(unread, through: host)
    XCTAssertEqual(host.marksRead, 0)
    let before = feed.readMarkKey(unread)
    await reload(feed, host, unread: 2)
    XCTAssertNotEqual(feed.readMarkKey(unread), before)
    await feed.markRead(unread, through: host)
    XCTAssertEqual(host.marksRead, 1)
    await feed.markRead(conversation(), through: host)
    XCTAssertEqual(host.marksRead, 1, "nothing is unread")
  }

  func testAThreadNamesItsAuthorsAndAsksAgainOnlyForNewOnes() async {
    let host = FakeHost(count: 3)
    let feed = FeedModel(conversationId: conversationId, maybeThreadId: "1", sleep: { _ in })
    await reload(feed, host)
    XCTAssertEqual(feed.messages.map(\.authorName), ["Name a", "Name a", "Name a"])
    host.count = 4
    await reload(feed, host)
    XCTAssertEqual(host.authorReads, 1)
    host.authorId = "b"
    await reload(feed, host)
    await reload(feed, host)
    XCTAssertEqual(host.authorReads, 2, "somebody nobody knows is asked about once")
    XCTAssertFalse(feed.top.showsSkeleton || feed.hasOlder)
    host.failsMessages = true
    let isRead = await feed.reload(conversation(), through: host, onShown: {})
    XCTAssertFalse(isRead)
    XCTAssertEqual(feed.laidOut.ids, ids(1...4))
  }

  // MARK: Reactions

  func testReactionsOnScreenAreReportedSeenOnce() async {
    let host = FakeHost(count: 100)
    host.unseen = UnseenReactions(count: 2, messages: ["50", "95"])
    let feed = feed()
    await reload(feed, host)
    look(feed, host, at: 90...100)
    look(feed, host, at: 89...99)
    await settle()
    XCTAssertEqual(host.actions, ["seen 95"])
    // The heart button goes to the oldest, seen from now on though its row isn't on screen.
    XCTAssertEqual(feed.takeOldestUnseenReaction(through: host), "50")
    XCTAssertEqual(feed.takeOldestUnseenReaction(through: host), "50")
    await settle()
    XCTAssertEqual(host.actions, ["seen 95", "seen 50"])
  }

  func testAFailedReadOfTheReactionsKeepsThemAndReadsAgain() async {
    let host = FakeHost(count: 100)
    host.unseen = UnseenReactions(count: 1, messages: ["50"])
    let feed = feed()
    await reload(feed, host)
    host.unseen = nil
    let isRead = await feed.reload(conversation(), through: host, onShown: {})
    XCTAssertFalse(isRead)
    XCTAssertEqual(feed.unseenReactions.count, 1)
  }

  // MARK: Transfers

  func testAMovingFileIsFollowedUntilItIsHere() async {
    let host = FakeHost(count: 100)
    host.maybeTransferState = "downloading"
    let waits = Waits()
    let feed = FeedModel(conversationId: conversationId, maybeThreadId: nil, sleep: { await waits.wait($0) })
    await reload(feed, host)
    XCTAssertTrue(feed.isTransferring)
    var shown = 0
    await feed.followTransfers(through: host) {
      shown += 1
      if shown == 2 { host.maybeTransferState = "local" }
    }
    XCTAssertFalse(feed.isTransferring)
    XCTAssertEqual(shown, 3)
    let waited = await waits.all
    XCTAssertEqual(waited, Array(repeating: .seconds(1), count: 3))
  }

  // MARK: Helpers

  private func feed() -> FeedModel {
    FeedModel(conversationId: conversationId, maybeThreadId: nil, sleep: { _ in })
  }

  private func reload(_ feed: FeedModel, _ host: FakeHost, unread: UInt32 = 0) async {
    await feed.reload(conversation(unread: unread), through: host, onShown: {})
  }

  /// The list shows these messages.
  private func look(_ feed: FeedModel, _ host: FakeHost, at shown: ClosedRange<Int>) {
    feed.rowsOnScreenChanged(VisibleRows(ids(shown).map { .message($0) }, in: feed.laidOut), through: host)
  }

  /// Lets what a call left running end: all of it runs on the main actor and waits for nothing else.
  private func settle() async {
    for _ in 0..<100 { await Task.yield() }
  }

  private func ids(_ range: ClosedRange<Int>) -> [String] { range.map(String.init) }

  private func conversation(unread: UInt32 = 0) -> ConversationItem {
    ConversationItem(
      id: conversationId, maybeSpaceId: nil, maybeSpaceName: nil, kind: .public, name: "general", topic: "",
      unreadCount: unread, mentionCount: 0, isFavorite: false, isMuted: false, canPost: true)
  }

  private func sentRow() -> ShownSends.Row {
    let id = ShownSends.pendingId("0123456789abcdef0011223344556677") ?? ""
    let quote = ReplyPreview(maybeMessage: "77", author: "a", excerpt: "where?", attachment: nil)
    let nowMs = Int64(Date().timeIntervalSince1970 * 1000)
    return ShownSends.Row(
      message: Message(id: id, conversationId: conversationId, authorId: "me", sentAtMs: nowMs, body: "here"),
      extras: MessageExtras(shownFor: id, maybeReply: quote))
  }

  private func notification(_ id: String) -> NotifiedConversation {
    NotifiedConversation(
      conversationId: conversationId, maybeName: "general", isDirect: false,
      maybeMessage: NotifiedMessage(
        messageId: id, maybeSenderId: "a", maybeSenderName: "Name a", maybeText: "news", maybeFileName: nil,
        maybeThreadId: nil, sentAtMs: 101_000))
  }
}

/// What a test's model waited for, without waiting.
private actor Waits {
  private(set) var all: [Duration] = []
  func wait(_ duration: Duration) { all.append(duration) }
}

/// The app around the messages: `count` messages in the store, read as the core reads them.
@MainActor
private final class FakeHost: FeedHost {
  let shownSends = ShownSends()
  var count: Int
  var authorId = "a"
  /// Messages in the outbox, listed after the others; their extras come with `pendingExtras`.
  var pending: [Message] = []
  var pendingExtras: [String: MessageExtras] = [:]
  var gaps: [HistoryGap] = []
  var maybeFirstUnread: String?
  var olderHistory = OlderHistory.complete
  var unseen: UnseenReactions? = UnseenReactions()
  var notified: Result<NotifiedConversation?, Error> = .success(nil)
  var maybeTransferState: String?
  var failsMessages = false
  var failsExtras = false
  /// Runs at every call: what the screen would draw at that moment.
  var whileAsked: () -> Void = {}
  var reads: [FeedRead] = []
  private(set) var reached: [String] = []
  private(set) var actions: [String] = []
  private(set) var firstUnreadReads = 0
  private(set) var authorReads = 0
  private(set) var marksRead = 0

  init(count: Int) { self.count = count }

  func perform(_ action: ChatAction) async {
    whileAsked()
    switch action {
    case .loadOlderHistory: actions.append("older")
    case .fillHistoryGap(_, let after, let edge): actions.append("gap \(after) \(edge.rawValue)")
    case .markReactionsSeen(_, let messageIds): actions.append("seen \(messageIds.joined(separator: " "))")
    default: XCTFail("not the messages' to ask")
    }
  }

  func messages(conversationId: String, span asked: FeedRead) async -> MessagePage? {
    whileAsked()
    reads.append(asked)
    guard !failsMessages else { return nil }
    let older = Int(asked.older)
    let last = asked.maybeNewest.flatMap { Int($0.id) }.map { min($0 + Int(asked.newer), count) } ?? count
    let first = asked.maybeOldest.flatMap { Int($0.id) }.map { $0 - older } ?? last - older + 1
    return page(max(first, 1), last)
  }

  func messages(conversationId: String, around messageId: String, older: UInt32, newer: UInt32) async -> MessagePage? {
    whileAsked()
    reached.append(messageId)
    guard !failsMessages, let at = Int(messageId), at <= count else { return nil }
    return page(max(at - Int(older), 1), min(at + Int(newer), count))
  }

  func thread(conversationId: String, threadId: String) async -> [Message]? {
    whileAsked()
    guard !failsMessages else { return nil }
    return (1...count).map(message)
  }

  func extras(conversationId: String, messageIds: [String]) async -> [String: MessageExtras] {
    await extrasIfRead(conversationId: conversationId, messageIds: messageIds) ?? [:]
  }

  func extrasIfRead(conversationId: String, messageIds: [String]) async -> [String: MessageExtras]? {
    whileAsked()
    guard !failsExtras else { return nil }
    var read = pendingExtras
    for id in messageIds where !pending.contains(where: { $0.id == id }) {
      read[id] = MessageExtras(shownFor: id, files: maybeTransferState.map { [file(id, state: $0)] }, sendState: nil)
    }
    return read
  }

  func warmThumbnails(_ refs: [ThumbnailRef]) async { whileAsked() }

  func displayNames() async -> [String: String] {
    whileAsked()
    return ["a": "Name a"]
  }

  func messageAuthors() async -> [String: MessageAuthor] {
    whileAsked()
    authorReads += 1
    return ["a": MessageAuthor(id: "a", displayName: "Name a")]
  }

  func firstUnread(conversationId: String) async -> String? {
    whileAsked()
    firstUnreadReads += 1
    return maybeFirstUnread
  }

  func readNotifiedConversation(_ conversationId: String) async -> Result<NotifiedConversation?, Error> {
    whileAsked()
    return notified
  }

  func olderHistory(conversationId: String) async -> OlderHistory? {
    whileAsked()
    return olderHistory
  }

  func keyCatchUp() async -> KeyCatchUpItem? {
    whileAsked()
    return nil
  }

  func unseenReactions(conversationId: String) async -> UnseenReactions? {
    whileAsked()
    return unseen
  }

  func markRead(conversationId: String, maybeThroughMessageId: String?) async { marksRead += 1 }

  private func page(_ first: Int, _ last: Int) -> MessagePage {
    let hasNewer = last < count
    return MessagePage(
      messages: (first...last).map(message) + (hasNewer ? [] : pending), hasOlder: first > 1, gaps: gaps,
      hasNewer: hasNewer, total: count)
  }

  private func message(_ number: Int) -> Message {
    Message(
      id: String(number), conversationId: conversationId, authorId: authorId, sentAtMs: Int64(number) * 1_000,
      body: "text \(number)")
  }

  private func file(_ messageId: String, state: String) -> FileInfo {
    FileInfo(
      conversation: conversationId, message: messageId, fileId: "f\(messageId)", fileName: "a.txt",
      mediaType: "text/plain", sizeBytes: 1, thumbnail: nil,
      transfer: FileTransfer(
        state: state, doneBytes: nil, totalBytes: nil, failedAttempts: nil, path: nil, reason: nil))
  }
}
