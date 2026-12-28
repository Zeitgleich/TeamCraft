import Foundation
import Observation

/// What the messages of a conversation need from the app around them: `AppModel`, or a fake in
/// tests. Each call gets it, as the composer's do (`ComposerHost`).
@MainActor
protocol FeedHost: AnyObject {
  var shownSends: ShownSends { get }
  func perform(_ action: ChatAction) async
  func messages(conversationId: String, span asked: FeedRead) async -> MessagePage?
  func messages(conversationId: String, around messageId: String, older: UInt32, newer: UInt32) async -> MessagePage?
  func thread(conversationId: String, threadId: String) async -> [Message]?
  func extras(conversationId: String, messageIds: [String]) async -> [String: MessageExtras]
  func extrasIfRead(conversationId: String, messageIds: [String]) async -> [String: MessageExtras]?
  func warmThumbnails(_ refs: [ThumbnailRef]) async
  func displayNames() async -> [String: String]
  func messageAuthors() async -> [String: MessageAuthor]
  func firstUnread(conversationId: String) async -> String?
  func readNotifiedConversation(_ conversationId: String) async -> Result<NotifiedConversation?, Error>
  func olderHistory(conversationId: String) async -> OlderHistory?
  func keyCatchUp() async -> KeyCatchUpItem?
  func unseenReactions(conversationId: String) async -> UnseenReactions?
  func markRead(conversationId: String, maybeThroughMessageId: String?) async
}

extension AppModel: FeedHost {
  func warmThumbnails(_ refs: [ThumbnailRef]) async {
    guard let core = try? await core() else { return }
    await ThumbnailCache.warm(refs, core: core)
  }
}

/// The messages of one conversation, or of one of its threads: reading them, paging both ways, the
/// holes in the history, the jump to a message, the reactions not seen yet and what is marked read
/// (#2887). `ChatPane` draws them and scrolls the list, whose rows on screen it tells.
///
/// The calls that follow a change get the conversation as their caller had it: a pass keeps the
/// unread count and the catch-up mark it started with, however long it reads.
@MainActor
@Observable
final class FeedModel {
  /// Rows below the oldest loaded one whose appearance loads the next older page: a few screens
  /// ahead, so a reader scrolling back doesn't meet the end of what is loaded (issue #1058).
  private static let aheadRows = 20
  /// How often a failed read is tried again before the next change does.
  private static let readRetries = 4
  /// How often the progress of a moving file is read.
  private static let transferInterval = Duration.seconds(1)

  let conversationId: String
  let maybeThreadId: String?

  private(set) var messages: [Message] = []
  private(set) var extras: [String: MessageExtras] = [:]
  private(set) var displayNames: [String: String] = [:]
  /// The messages laid out for the list, built when they change (#2180).
  private(set) var laidOut = MessageFeed()
  /// The first read of the messages came back (#2008): until then placeholders stand in for them.
  private(set) var hasLoadedMessages = false
  /// The oldest unread message when the conversation was opened, with the divider above it (#2013).
  private(set) var maybeFirstUnreadId: String?
  private(set) var hasOlder = false
  /// The feed holds a window away from the newest messages (issue #2618): it pages forward, and new
  /// messages are counted for the jump down instead of shown.
  private(set) var hasNewer = false
  /// Messages that arrived while the window is away from the newest.
  private(set) var arrivals = 0
  /// The reader is at the end of the list, as the list says.
  private(set) var isAtBottom = true
  private(set) var maybeKeyCatchUp: KeyCatchUpItem?
  /// Others' reactions to the user's messages not seen yet: the heart button (issue #1009).
  private(set) var unseenReactions = UnseenReactions()
  private var isLoadingOlder = false
  /// Older history the store doesn't hold: asked for when the feed reaches the store's end.
  private var serverHistory = OlderHistory.complete

  // Drawn by nothing, so a change of it renders nothing: scrolling changes some of it (#2180).

  /// The rows shown last came from a window away from the newest messages, or left one (issue
  /// #2618): their newest row moved by paging, not by a new message.
  @ObservationIgnored private(set) var isWindowChange = false
  @ObservationIgnored private var rowsOnScreen = VisibleRows()
  @ObservationIgnored private var reactionMarks = ReactionMarks()
  /// Holes in the history among the messages (issue #1438): a catch-up read the newest ones first.
  @ObservationIgnored private var gaps: [HistoryGap] = []
  /// A page of a hole was asked for; the next read says how it stands.
  @ObservationIgnored private var isFillingGap = false
  @ObservationIgnored private var isLoadingNewer = false
  @ObservationIgnored private var maybePaged: PagedFeed?
  /// The opening read looked for unread messages already.
  @ObservationIgnored private var hasLookedForUnread = false
  /// What the notification that opened it showed, until the store has it (#1065, #2374).
  @ObservationIgnored private var maybeNotified: NotifiedConversation?
  /// The linked message last read toward: reached once, not on every change.
  @ObservationIgnored private var maybeReachedLink: String?
  /// Who wrote the thread's messages (a thread read names no authors), read again only when
  /// somebody not asked about yet writes.
  @ObservationIgnored private var threadAuthors: [String: MessageAuthor] = [:]
  @ObservationIgnored private var askedThreadAuthors: Set<String> = []
  /// Whether this conversation caught up with the server once open (#1521).
  @ObservationIgnored private var maybeCatchUp: CatchUpMeasure?
  /// Waits between tries and reads (tests don't wait).
  @ObservationIgnored private let sleep: @Sendable (Duration) async throws -> Void

  init(
    conversationId: String, maybeThreadId: String?,
    sleep: @escaping @Sendable (Duration) async throws -> Void = { try await Task.sleep(for: $0) }
  ) {
    self.conversationId = conversationId
    self.maybeThreadId = maybeThreadId
    self.sleep = sleep
  }

  /// The rows above the oldest message: the skeleton before the first read, older history on its
  /// way or failed.
  var top: MessageListTop {
    let older: MessageListTop.OlderRow =
      if (hasOlder && isLoadingOlder) || (!hasOlder && serverHistory == .loading) {
        .loading
      } else if !hasOlder && serverHistory == .failed {
        .failed
      } else {
        .none
      }
    return MessageListTop(showsSkeleton: maybeThreadId == nil && !hasLoadedMessages && messages.isEmpty, older: older)
  }

  /// A file of a shown message moves (`followTransfers`).
  var isTransferring: Bool {
    extras.values.contains { $0.files?.contains { $0.transfer.isInProgress } == true }
  }

  // MARK: Reading

  /// The messages with their extras and names, and what shows with them; `false` when a read
  /// failed, which keeps what is shown. `onShown` runs with the new rows.
  @discardableResult
  func reload(_ conversation: ConversationItem, through host: some FeedHost, onShown: () -> Void) async -> Bool {
    // The messages are shown together with their extras and the senders' names (issue #1425): one
    // of them alone draws bubbles that change height once the rest arrives, and the feed jumps. So
    // nothing is awaited between those writes.
    if let threadId = maybeThreadId { return await reloadThread(threadId, through: host, onShown: onShown) }
    return await reloadConversation(conversation, through: host, onShown: onShown)
  }

  /// After a change that moved nothing of this conversation's (#2533), only while they last: the
  /// server's answer for older history, the notified message and the key catch-up, whose progress
  /// moves with other conversations' records. Otherwise it calls nothing.
  func quickPass(through host: some FeedHost) async {
    if maybeThreadId == nil && serverHistory == .loading { await readOlderHistory(through: host) }
    if maybeThreadId == nil && maybeNotified != nil,
      case .success(let notified) = await host.readNotifiedConversation(conversationId)
    {
      maybeNotified = notified
      rebuild(through: host)
    }
    if maybeKeyCatchUp != nil { maybeKeyCatchUp = await host.keyCatchUp() }
  }

  /// Lays the messages out for the list once per read, not on every render (#2180), with the rows
  /// the composer shows ahead of the core. A thread shows no holes.
  func rebuild(through host: some FeedHost) {
    // A read that brought nothing new (a change elsewhere in the store) keeps the revision: the
    // list isn't applied again, which would stop a scroll in flight.
    let fromStore = maybeThreadId == nil ? withNotified(messages, maybeNotified) : messages
    // A window away from the newest messages has no end to add sends to (issue #2618).
    let shown = hasNewer ? fromStore : ShownSends.merged(fromStore, host.shownSends.all[shownPlace])
    var next = messageFeed(shown, gaps: maybeThreadId == nil ? gaps : [], revision: laidOut.revision)
    guard next != laidOut else { return }
    next.revision = laidOut.revision &+ 1
    laidOut = next
  }

  /// While a file moves, its progress is read every second (the core reports changes in the store,
  /// not every chunk).
  func followTransfers(through host: some FeedHost, onShown: () -> Void) async {
    while isTransferring {
      try? await sleep(Self.transferInterval)
      if Task.isCancelled { return }
      let read = await host.extras(conversationId: conversationId, messageIds: messages.map(\.id))
      await warmThumbnails(of: read, through: host)
      extras = read
      onShown()
    }
  }

  // MARK: Read marks

  /// What is shown is read: once the first messages show, and whenever the list says something
  /// here is unread or a new message shows (`readMarkKey`).
  func markRead(_ conversation: ConversationItem, through host: some FeedHost) async {
    guard hasLoadedMessages, conversation.unreadCount > 0 else { return }
    await host.markRead(conversationId: conversationId, maybeThroughMessageId: nil)
  }

  func readMarkKey(_ conversation: ConversationItem) -> ReadMarkKey {
    ReadMarkKey(isLoaded: hasLoadedMessages, hasUnread: conversation.unreadCount > 0, maybeNewestId: messages.last?.id)
  }

  // MARK: The rows on screen

  /// The rows on screen changed: page back or forward, fill a hole or see reactions as the reader
  /// nears them.
  func rowsOnScreenChanged(_ rows: VisibleRows, through host: some FeedHost) {
    rowsOnScreen = rows
    pageBackIfNearOldest(through: host)
    pageForwardIfNearNewest(through: host)
    reportSeenReactions(through: host)
    fillGapIfNear(through: host)
  }

  func atBottomChanged(_ atBottom: Bool) {
    isAtBottom = atBottom
    // At the newest messages a reread doesn't grow with every new one (#2533).
    maybePaged?.isAtNewest = atBottom
  }

  // MARK: Paging

  func loadOlder(through host: some FeedHost) async {
    guard maybeThreadId == nil, !isLoadingOlder else { return }
    guard hasOlder else {
      // The core answers in the store: the change that follows says how it went.
      if serverHistory != .complete && serverHistory != .loading {
        serverHistory = .loading
        Perf.begin(.olderHistoryPage, key: conversationId)
        await host.perform(.loadOlderHistory(conversationId: conversationId))
      }
      return
    }
    isLoadingOlder = true
    defer { isLoadingOlder = false }
    // A failed read keeps what is shown; the trigger row asks again when it scrolls back in.
    guard let page = await paged(through: host).older() else { return }
    await show(page, through: host)
  }

  /// The next newer page of a window away from the newest messages (issue #2618).
  func loadNewer(through host: some FeedHost) async {
    guard maybeThreadId == nil, hasNewer, !isLoadingNewer else { return }
    isLoadingNewer = true
    defer { isLoadingNewer = false }
    // A failed read keeps what is shown; the rows near the end ask again when they scroll.
    guard let page = await paged(through: host).newer() else { return }
    await show(page, through: host)
  }

  /// The newest page in place of a window away from it; `false` when it couldn't be read.
  func showNewest(through host: some FeedHost) async -> Bool {
    guard let page = await paged(through: host).toNewest() else { return false }
    await show(page, through: host)
    return true
  }

  /// The window around `messageId`, however far away it is (issue #2618); `false` when it is no
  /// message of this conversation or the read failed: the rows shown stay.
  func reach(_ messageId: String, through host: some FeedHost) async -> Bool {
    guard let page = await paged(through: host).reach(messageId) else { return false }
    await show(page, through: host)
    return true
  }

  /// A linked message older than the loaded rows: one read reaches it, however far back it is, and
  /// the next feed revision focuses it.
  func reachLink(_ messageId: String, through host: some FeedHost) async {
    guard maybeThreadId == nil, maybeReachedLink != messageId else { return }
    maybeReachedLink = messageId
    _ = await reach(messageId, through: host)
  }

  /// "Try again" at a hole whose last request failed, from the side the reader is on now.
  func retryGap(_ gap: HistoryGap, through host: some FeedHost) {
    let firstVisible = rowsOnScreen.range(in: laidOut)?.lowerBound ?? 0
    fillGap(gap, from: gapEdge(gap, firstVisible: firstVisible), through: host)
  }

  // MARK: Reactions

  /// The heart button: the oldest message with an unseen reaction, seen from now on; `nil` without
  /// one.
  func takeOldestUnseenReaction(through host: some FeedHost) -> String? {
    guard let oldest = unseenReactions.messages.first else { return nil }
    if reactionMarks.jumped(to: oldest) { markReactionsSeen([oldest], through: host) }
    return oldest
  }

  // MARK: Performance data (#1521)

  func opened() { maybeCatchUp = CatchUpMeasure(conversationId: conversationId) }

  /// The app came back to the foreground with this conversation open.
  func resumed() { maybeCatchUp?.resumed() }

  func closed() {
    Perf.cancel(.olderHistoryPage, key: conversationId)
    maybeCatchUp?.dispose()
  }

  // MARK: Private

  private var shownPlace: ShownSends.Place {
    ShownSends.Place(conversationId: conversationId, maybeThreadId: maybeThreadId)
  }

  private func reloadThread(_ threadId: String, through host: some FeedHost, onShown: () -> Void) async -> Bool {
    let shownRead = host.shownSends.read()
    guard let read = await host.thread(conversationId: conversationId, threadId: threadId) else { return false }
    let maybeExtras = await host.extrasIfRead(conversationId: conversationId, messageIds: read.map(\.id))
    await warmThumbnails(of: maybeExtras, through: host)
    await loadDisplayNamesOnce(through: host)
    let unknown = Set(read.map(\.authorId)).subtracting(threadAuthors.keys)
    if !unknown.isSubset(of: askedThreadAuthors) {
      askedThreadAuthors.formUnion(unknown)
      threadAuthors = await host.messageAuthors()
    }
    messages = read.map { $0.named(threadAuthors) }
    showRead(read, extras: maybeExtras, began: shownRead, through: host, onShown: onShown)
    maybeKeyCatchUp = await host.keyCatchUp()
    return maybeExtras != nil
  }

  private func reloadConversation(
    _ conversation: ConversationItem, through host: some FeedHost, onShown: () -> Void
  ) async -> Bool {
    // A failed read keeps what is shown and tries again a few times (the store may be opening
    // again just now, #2206); after that the next change reads again.
    let shownRead = host.shownSends.read()
    guard let page = await paged(through: host).reread(retries: Self.readRetries) else { return false }
    // Before the first messages show, and before they are marked read.
    if !hasLookedForUnread {
      hasLookedForUnread = true
      if conversation.unreadCount > 0 { maybeFirstUnreadId = await host.firstUnread(conversationId: conversationId) }
    }
    let maybeExtras = await host.extrasIfRead(conversationId: conversationId, messageIds: page.messages.map(\.id))
    await warmThumbnails(of: maybeExtras, through: host)
    await loadDisplayNamesOnce(through: host)
    // A read that fails keeps the notified row shown, until one says the store has it (#2374).
    if case .success(let notified) = await host.readNotifiedConversation(conversationId) { maybeNotified = notified }
    take(page, through: host)
    showRead(page.messages, extras: maybeExtras, began: shownRead, through: host, onShown: onShown)
    hasOlder = page.hasOlder
    observePerf(page, isCatchingUp: conversation.isCatchingUp)
    isFillingGap = false
    await readOlderHistory(through: host)
    pageBackIfNearOldest(through: host)
    fillGapIfNear(through: host)
    maybeKeyCatchUp = await host.keyCatchUp()
    let isUnseenRead = await readUnseenReactions(through: host)
    return maybeExtras != nil && isUnseenRead
  }

  /// A page read beyond the rows shown (paged back or forward, or reaching a message), with its
  /// extras.
  private func show(_ page: MessagePage, through host: some FeedHost) async {
    let read = await host.extras(conversationId: conversationId, messageIds: page.messages.map(\.id))
    await warmThumbnails(of: read, through: host)
    take(page, through: host)
    rebuild(through: host)
    extras = read
    hasOlder = page.hasOlder
  }

  /// The rows of `page` and where they lie. `isWindowChange` first: the list asks for it as the
  /// newest row changes. A message that arrives at the end eases in (the list sees it,
  /// `MessageFeed.isArrival`); the first load and history paging don't animate (#2005).
  private func take(_ page: MessagePage, through host: some FeedHost) {
    isWindowChange = hasNewer || page.hasNewer
    hasNewer = page.hasNewer
    arrivals = paged(through: host).arrivals
    messages = page.messages
    gaps = page.gaps
  }

  /// Shows the `messages` just set. In this order: the core's rows (`tail`) replace the ones the
  /// composer showed ahead of it, then the list is laid out, then the extras; so a sent message
  /// shows neither twice nor without its quote. A failed read keeps the extras shown (the next
  /// pass reads them again).
  private func showRead(
    _ tail: [Message], extras maybeRead: [String: MessageExtras]?, began shownRead: Int64, through host: some FeedHost,
    onShown: () -> Void
  ) {
    host.shownSends.settle(place: shownPlace, tail: tail, extras: maybeRead ?? [:], read: shownRead)
    rebuild(through: host)
    hasLoadedMessages = true
    if let read = maybeRead { extras = read }
    onShown()
  }

  /// Reads and decodes the thumbnails the extras name before they show (#2180, #2674): an album
  /// draws its pictures on the first paint. Awaited before the rows change, so rows and extras
  /// still show together (#1425).
  private func warmThumbnails(of maybeRead: [String: MessageExtras]?, through host: some FeedHost) async {
    guard let read = maybeRead else { return }
    let refs: [ThumbnailRef] = read.values.flatMap { item -> [ThumbnailRef] in
      let quoted = [item.maybeLinkPreview?.maybeImage, item.maybeReply?.attachment?.thumbnail].compactMap { $0 }
      return (item.files ?? []).compactMap(\.thumbnail) + quoted
    }
    guard !refs.isEmpty else { return }
    await host.warmThumbnails(refs)
  }

  /// The senders' names, read once with the first messages so no bubble shows without its sender.
  private func loadDisplayNamesOnce(through host: some FeedHost) async {
    guard displayNames.isEmpty else { return }
    displayNames = await host.displayNames()
  }

  /// What the server holds beyond the store, and the end of a page's measure once it is shown.
  private func readOlderHistory(through host: some FeedHost) async {
    if let history = await host.olderHistory(conversationId: conversationId) { serverHistory = history }
    if serverHistory != .loading && Perf.isRunning(.olderHistoryPage, key: conversationId) {
      // The page asked for is shown, or none came (history.older_page).
      Perf.end(.olderHistoryPage, key: conversationId, isOk: serverHistory != .failed)
    }
  }

  /// Performance data (#1521): a send ends once the server took it, the catch-up once the store
  /// has what the server has. The switch ends when the list shows the first read (`ChatPane`).
  private func observePerf(_ page: MessagePage, isCatchingUp: Bool) {
    if Perf.isRunning(.messageSend, key: conversationId) && !page.messages.contains(where: \.isPending) {
      Perf.end(.messageSend, key: conversationId)
    }
    let isFromPush = maybeNotified != nil
    maybeCatchUp?.observe(isBehind: isFromPush || isCatchingUp, isFromPush: isFromPush, hasGaps: !page.gaps.isEmpty)
  }

  /// `false` when the read failed, which keeps those shown.
  private func readUnseenReactions(through host: some FeedHost) async -> Bool {
    let maybeUnseen = await host.unseenReactions(conversationId: conversationId)
    if let unseen = maybeUnseen { unseenReactions = unseen }
    reportSeenReactions(through: host)
    return maybeUnseen != nil
  }

  /// Rows on screen whose reactions wait unseen are seen now.
  private func reportSeenReactions(through host: some FeedHost) {
    let seen = reactionMarks.seen(onScreen: rowsOnScreen.ids, unseen: unseenReactions)
    guard !seen.isEmpty else { return }
    markReactionsSeen(seen, through: host)
  }

  private func markReactionsSeen(_ messageIds: [String], through host: some FeedHost) {
    Task { await host.perform(.markReactionsSeen(conversationId: conversationId, messageIds: messageIds)) }
  }

  /// A reader within `aheadRows` of the oldest row asks for the next page: as the rows on screen
  /// change, and when rows arrive or a request ended (no row on screen changes then).
  private func pageBackIfNearOldest(through host: some FeedHost) {
    guard maybeThreadId == nil, hasOlder || serverHistory == .available, !isLoadingOlder,
      rowsOnScreen.isNearOldest(in: laidOut, ahead: Self.aheadRows)
    else { return }
    Task { await loadOlder(through: host) }
  }

  /// A reader within `aheadRows` of the newest row of a window away from the newest messages asks
  /// for the next newer page (issue #2618).
  private func pageForwardIfNearNewest(through host: some FeedHost) {
    guard maybeThreadId == nil, hasNewer, !isLoadingNewer, let visible = rowsOnScreen.range(in: laidOut),
      visible.upperBound >= laidOut.messageCount - 1 - Self.aheadRows
    else { return }
    Task { await loadNewer(through: host) }
  }

  /// Asks for a page of a hole in the history once it comes within `aheadRows` of the rows on
  /// screen (`gapToFill`, as web and desktop do). Not at the bottom of a list that scrolls, so
  /// opening a conversation costs no extra request: the catch-up reads the hole by itself.
  private func fillGapIfNear(through host: some FeedHost) {
    guard maybeThreadId == nil, !isFillingGap, !gaps.isEmpty,
      let visible = rowsOnScreen.range(in: laidOut),
      !isAtBottom || visible.lowerBound == 0,
      let request = gapToFill(
        gaps, firstVisible: visible.lowerBound, lastVisible: visible.upperBound, ahead: Self.aheadRows)
    else { return }
    fillGap(request.gap, from: request.edge, through: host)
  }

  private func fillGap(_ gap: HistoryGap, from edge: GapEdge, through host: some FeedHost) {
    isFillingGap = true
    Task { await host.perform(.fillHistoryGap(conversationId: conversationId, after: gap.after, edge: edge)) }
  }

  /// The window of the conversation the messages come from, made with the first read.
  private func paged(through host: some FeedHost) -> PagedFeed {
    if let maybePaged { return maybePaged }
    let paged = PagedFeed(
      sleep: sleep,
      reach: { [conversationId] messageId, older, newer in
        await host.messages(conversationId: conversationId, around: messageId, older: older, newer: newer)
      },
      read: { [conversationId] asked in
        await host.messages(conversationId: conversationId, span: asked)
      })
    paged.isAtNewest = isAtBottom
    maybePaged = paged
    return paged
  }
}

/// When a conversation pane marks what it shows read.
struct ReadMarkKey: Hashable {
  let isLoaded: Bool
  let hasUnread: Bool
  let maybeNewestId: String?
}
