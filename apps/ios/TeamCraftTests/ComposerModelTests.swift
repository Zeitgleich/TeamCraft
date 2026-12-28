import XCTest

@testable import TeamCraft

private let conversation = "4242"
private let place = ShownSends.Place(conversationId: conversation)
private let dueAt: Int64 = 1_900_000_000_000

/// Sending, scheduling and what comes back, without a screen or a core (#2845); the cases of
/// Android's `ComposerStateTest`.
@MainActor
final class ComposerModelTests: XCTestCase {
  func testASentMessageShowsAtOnceAndLeavesAnEmptyComposer() async {
    let host = FakeHost()
    let composer = composer()
    composer.draft = " lunch "
    composer.maybeReply = reply("77")
    var leftWith: (rows: Int, draft: String)?
    host.whileSending = {
      XCTAssertEqual(composer.draft, "")
      XCTAssertNil(composer.maybeReply)
      XCTAssertEqual(host.shownSends.all[place]?.first?.message.body, "lunch")
      XCTAssertEqual(host.shownSends.all[place]?.first?.extras.maybeReply?.maybeMessage, "77")
    }

    let isSent = await composer.send(through: host) {
      leftWith = (host.shownSends.all[place]?.count ?? 0, composer.draft)
    }

    XCTAssertTrue(isSent)
    XCTAssertEqual(leftWith?.rows, 1)
    XCTAssertEqual(leftWith?.draft, "")
    XCTAssertEqual(host.sent.count, 1)
    XCTAssertEqual(host.sent.first?.body, "lunch")
    XCTAssertEqual(host.sent.first?.maybeReplyToId, "77")
    XCTAssertFalse(composer.isSendFailed)
  }

  func testASecondTapSendsNothing() async {
    let host = FakeHost()
    let composer = composer()
    composer.draft = "lunch"
    await send(composer, host)
    let isSent = await composer.send(through: host, onLeave: {})
    XCTAssertFalse(isSent)
    XCTAssertEqual(host.sent.count, 1)
  }

  func testAFailedSendGivesEverythingBack() async throws {
    let host = FakeHost()
    host.draftItems = [item("d2")]
    let composer = composer()
    await composer.loadDraft(through: host)
    composer.draft = "lunch"
    await composer.attach([picked("a.txt")], through: host)
    composer.maybeReply = reply("77")
    let files = composer.attachments
    host.draftItems.insert(item(try XCTUnwrap(files.first?.maybeDraftId)), at: 0)
    await composer.reloadDraftFiles(through: host)
    host.refuses = true
    host.whileSending = {
      XCTAssertEqual(host.shownSends.all[place]?.first?.extras.files?.count, 2)
      XCTAssertTrue(composer.attachments.isEmpty)
      XCTAssertTrue(composer.otherFiles.isEmpty)
    }

    await send(composer, host)

    XCTAssertNil(host.shownSends.all[place])
    XCTAssertEqual(composer.draft, "lunch")
    XCTAssertEqual(composer.attachments, files)
    XCTAssertEqual(composer.otherFiles.map(\.id), ["d2"])
    XCTAssertEqual(composer.maybeReply, reply("77"))
    XCTAssertEqual(composer.attachmentError, .sendFailed)
  }

  func testWhatWasTypedSinceAFailedSendStays() async {
    let host = FakeHost()
    let composer = composer()
    composer.draft = "lunch"
    composer.maybeReply = reply("77")
    host.refuses = true
    host.whileSending = {
      composer.draft = "the next one"
      composer.maybeReply = self.reply("88")
    }
    await send(composer, host)
    XCTAssertEqual(composer.draft, "the next one")
    XCTAssertEqual(composer.maybeReply, reply("88"))
    XCTAssertTrue(composer.isSendFailed)
  }

  /// The list can't draw a file the draft doesn't list yet: the message comes with the core's row.
  func testASendTheListCannotShowWaitsForTheCoresRow() async {
    let host = FakeHost()
    let composer = composer()
    await composer.attach([picked("a.txt")], through: host)
    host.whileSending = { XCTAssertNil(host.shownSends.all[place]) }
    await send(composer, host)
    XCTAssertEqual(host.sent.first?.files.count, 1)
    XCTAssertTrue(composer.attachments.isEmpty)
  }

  func testASendTakesItsFilesAndTheDraftsAndLeavesLaterOnes() async {
    let host = FakeHost()
    host.draftItems = [item("d2"), item("d3", state: "failed")]
    let composer = composer()
    await composer.loadDraft(through: host)
    await composer.attach([picked("a.txt")], through: host)
    let later = picked("later.txt")
    host.afterSending = { await composer.attach([later], through: host) }
    await send(composer, host)
    XCTAssertEqual(host.sent.first?.files.map(\.fileName), ["a.txt"])
    XCTAssertEqual(host.sent.first?.draftFiles.map(\.id), ["d2"])
    XCTAssertEqual(composer.attachments.map(\.fileName), ["later.txt"])
    XCTAssertEqual(composer.otherFiles.map(\.id), ["d3"])
  }

  func testAnExpiredDraftFileStopsTheSend() async {
    let host = FakeHost()
    host.draftItems = [item("d1", state: "expired")]
    let composer = composer()
    await composer.loadDraft(through: host)
    composer.draft = "lunch"
    let isSent = await composer.send(through: host, onLeave: { XCTFail("it stays") })
    XCTAssertFalse(isSent)
    XCTAssertTrue(host.sent.isEmpty)
    XCTAssertEqual(composer.draft, "lunch")
    XCTAssertEqual(composer.attachmentError, .draftFilesExpired)
  }

  func testAVoiceMessageLeavesTheTextAlone() async {
    let host = FakeHost()
    let composer = composer()
    composer.draft = "half a thought"
    composer.maybeReply = reply("77")
    await composer.sendVoice(picked("voice.ogg"), through: host)
    XCTAssertEqual(composer.draft, "half a thought")
    XCTAssertNil(composer.maybeReply)
    XCTAssertEqual(host.sent.first?.body, "")
    XCTAssertEqual(host.sent.first?.maybeReplyToId, "77")
  }

  func testAnEditIsNoNewMessage() async {
    let host = FakeHost()
    let composer = composer()
    composer.startEditing(message("9", body: "lunhc"))
    composer.draft = "lunch"
    await send(composer, host)
    XCTAssertTrue(host.sent.isEmpty)
    XCTAssertEqual(host.edits, ["9: lunch"])
    XCTAssertNil(composer.maybeEditing)
    XCTAssertEqual(composer.draft, "")
  }

  func testAScheduledMessageClearsTheComposer() async {
    let host = FakeHost()
    let composer = composer()
    composer.draft = "lunch"
    composer.maybeReply = reply("77")
    await composer.schedule(dueAtMs: dueAt, through: host)
    XCTAssertEqual(host.scheduled.first?.dueAtMs, dueAt)
    XCTAssertEqual(host.scheduled.first?.request.body, "lunch")
    XCTAssertEqual(host.scheduled.first?.request.maybeReplyToId, "77")
    XCTAssertEqual(composer.draft, "")
    XCTAssertNil(composer.maybeReply)
  }

  func testARefusedScheduleComesBackAndItsRetryIsTheSameMessage() async {
    let host = FakeHost()
    let composer = composer()
    host.maybeScheduleFailure = .network
    await schedule("lunch", composer, host)
    XCTAssertEqual(composer.draft, "lunch")
    XCTAssertTrue(composer.isSendFailed)

    host.maybeScheduleFailure = nil
    await schedule("lunch", composer, host)
    XCTAssertEqual(host.scheduledIds[0], host.scheduledIds[1])

    // The server took it: the same words again are another message.
    await schedule("lunch", composer, host)
    XCTAssertNotEqual(host.scheduledIds[1], host.scheduledIds[2])
  }

  func testATextTooLongToScheduleSaysSo() async {
    let host = FakeHost()
    let composer = composer()
    host.maybeScheduleFailure = .tooLarge
    await schedule("lunch", composer, host)
    XCTAssertTrue(composer.isScheduleTooLarge)
    XCTAssertFalse(composer.isSendFailed)
  }

  func testAnotherTextAfterARefusedScheduleIsAnotherMessage() async {
    let host = FakeHost()
    let composer = composer()
    host.maybeScheduleFailure = .network
    await schedule("lunch", composer, host)
    type("dinner", composer)
    await schedule("lunch", composer, host)
    XCTAssertNotEqual(host.scheduledIds[0], host.scheduledIds[1])
  }

  /// Leaving stores the last words once, and only when the pause hadn't.
  func testLeavingStoresTheWaitingDraft() async {
    let host = FakeHost()
    let composer = composer()
    await composer.loadDraft(through: host)
    type("half a thou", composer)
    await composer.saveDraft(through: host)
    await composer.saveDraft(through: host)
    XCTAssertEqual(host.drafts, ["half a thou"])
  }

  /// Before the stored draft was read, the empty field must not replace it.
  func testNothingIsStoredBeforeTheDraftWasRead() async {
    let host = FakeHost()
    host.storedDraft = "from yesterday"
    let composer = composer()
    composer.draftChanged(to: "")
    await composer.saveDraft(through: host)
    XCTAssertTrue(host.drafts.isEmpty)
    await composer.loadDraft(through: host)
    XCTAssertEqual(composer.draft, "from yesterday")
  }

  func testAnEditIsNotStoredAsTheDraft() async {
    let host = FakeHost()
    let composer = composer()
    await composer.loadDraft(through: host)
    composer.startEditing(message("9", body: "lunch"))
    composer.draftChanged(to: composer.draft)
    await composer.saveDraft(through: host)
    XCTAssertTrue(host.drafts.isEmpty)
  }

  /// The user left while it was sent; the core refuses it: the draft has the text and the reply for
  /// the next visit (#2888).
  func testASendThatFailsAfterLeavingIsBackInTheDraft() async {
    let host = FakeHost()
    let left = composer()
    await left.loadDraft(through: host)
    type("lunch", left)
    left.maybeReply = reply("77")
    host.refuses = true
    host.afterSending = { await self.leave(left, host) }
    await send(left, host)
    // Nothing draws the composer left behind: no change of it is told or stored any more.
    let next = composer()
    await next.loadDraft(through: host)
    await next.loadReply(through: host)
    XCTAssertEqual(next.draft, "lunch")
    XCTAssertEqual(next.maybeReply, reply("77"))
  }

  func testAScheduleThatFailsAfterLeavingIsBackInTheDraft() async {
    let host = FakeHost()
    let left = composer()
    await left.loadDraft(through: host)
    type("lunch", left)
    host.maybeScheduleFailure = .network
    host.afterSending = { await self.leave(left, host) }
    await left.schedule(dueAtMs: dueAt, through: host)
    let next = composer()
    await next.loadDraft(through: host)
    XCTAssertEqual(next.draft, "lunch")
  }

  func testWhatWasWrittenOnReturningStaysWhenTheSendFails() async {
    let host = FakeHost()
    let left = composer()
    await left.loadDraft(through: host)
    type("lunch", left)
    host.refuses = true
    host.afterSending = {
      await self.leave(left, host)
      host.storedDraft = "the next one"
    }
    await send(left, host)
    XCTAssertEqual(host.storedDraft, "the next one")
  }

  func testAThreadsComposerReadsNoReplyOfTheConversation() async {
    let host = FakeHost()
    host.maybeStoredReply = reply("77")
    let inThread = composer(threadId: "55")
    await inThread.loadReply(through: host)
    XCTAssertNil(inThread.maybeReply)
    inThread.draft = "lunch"
    await send(inThread, host)
    XCTAssertEqual(host.sent.first?.maybeThreadId, "55")
    XCTAssertNil(host.sent.first?.maybeReplyToId)
  }

  func testAnEditedPictureTakesThePlaceOfThePickedOne() async throws {
    let host = FakeHost()
    let composer = composer()
    await composer.attach([picked("a.jpg"), picked("b.jpg")], through: host)
    let first = try XCTUnwrap(composer.attachments.first)
    await composer.replace(first, with: picked("a-cropped.jpg"), through: host).value
    XCTAssertEqual(composer.attachments.map(\.fileName), ["a-cropped.jpg", "b.jpg"])
    XCTAssertNotEqual(composer.attachments.first?.maybeDraftId, first.maybeDraftId)
    XCTAssertEqual(host.attached, ["a.jpg", "b.jpg", "a-cropped.jpg"])
  }

  private func composer(threadId: String? = nil) -> ComposerModel {
    ComposerModel(conversationId: conversation, maybeThreadId: threadId, myId: "me")
  }

  private func send(_ composer: ComposerModel, _ host: FakeHost) async {
    _ = await composer.send(through: host, onLeave: {})
  }

  /// As the view does: the text changes, then its change is told.
  private func type(_ text: String, _ composer: ComposerModel) {
    composer.draft = text
    composer.draftChanged(to: text)
  }

  /// As the view does on its way out: the emptied composer is told and stored.
  private func leave(_ composer: ComposerModel, _ host: FakeHost) async {
    composer.draftChanged(to: composer.draft)
    host.maybeStoredReply = composer.maybeReply
    await composer.saveDraft(through: host)
  }

  private func schedule(_ text: String, _ composer: ComposerModel, _ host: FakeHost) async {
    type(text, composer)
    await composer.schedule(dueAtMs: dueAt, through: host)
    composer.draftChanged(to: composer.draft)
  }

  private func reply(_ id: String) -> ComposerReply { ComposerReply(message: message(id, body: "where?")) }

  private func message(_ id: String, body: String) -> Message {
    Message(id: id, conversationId: conversation, authorId: "300", sentAtMs: 1_000, body: body, maybeThreadId: nil)
  }

  private func picked(_ name: String) -> PickedFile {
    PickedFile(fileName: name, mediaType: "text/plain", path: "/staged/\(name)")
  }

  private func item(_ id: String, state: String = "ready") -> DraftFileItem {
    DraftFileItem(id: id, fileName: "\(id).txt", mediaType: "text/plain", state: DraftFileStateWire(state: state))
  }
}

/// The app around the composer: keeps what it was asked for and answers as the test says.
@MainActor
private final class FakeHost: ComposerHost {
  let shownSends = ShownSends()
  var storedDraft = ""
  var maybeStoredReply: ComposerReply?
  var draftItems: [DraftFileItem] = []
  var refuses = false
  var maybeScheduleFailure: AppFailure?
  /// Runs while the core has the send, before it answers.
  var whileSending: () -> Void = {}
  var afterSending: () async -> Void = {}
  private(set) var sent: [SendRequest] = []
  private(set) var scheduled: [(request: SendRequest, dueAtMs: Int64)] = []
  private(set) var drafts: [String] = []
  private(set) var edits: [String] = []
  private(set) var attached: [String] = []

  var scheduledIds: [String?] { scheduled.map(\.request.maybeClientMessageId) }

  func perform(_ action: ChatAction) async {
    switch action {
    case .setDraft(_, _, let body):
      drafts.append(body)
      storedDraft = body
    case .setDraftReply(_, let reply): maybeStoredReply = reply
    case .editMessage(_, let id, let body): edits.append("\(id): \(body)")
    case .attachDraftFiles(_, _, let files): attached += files.map(\.fileName)
    default: break
    }
  }

  func performChecked(_ action: ChatAction) async -> Bool {
    guard case .sendMessage(let request) = action else { return true }
    sent.append(request)
    whileSending()
    await afterSending()
    return !refuses
  }

  func performReporting(_ action: ChatAction) async -> AppFailure? {
    if case .scheduleMessage(let request, let dueAtMs) = action { scheduled.append((request, dueAtMs)) }
    await afterSending()
    return maybeScheduleFailure
  }

  func draft(conversationId: String, threadId: String?) async -> String { storedDraft }
  func draftReply(conversationId: String) async -> ComposerReply? { maybeStoredReply }
  func draftFiles(conversationId: String, threadId: String?) async -> [DraftFileItem]? { draftItems }
}
