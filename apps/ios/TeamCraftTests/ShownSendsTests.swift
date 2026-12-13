import XCTest

@testable import TeamCraft

private let conversation = "42"
private let clientId = "0123456789abcdef0011223344556677"
private let thread = "17"
private let here = ShownSends.Place(conversationId: conversation)

/// A send shows in the list at once and gives way to the core's row (#2532, #2729); the rules of
/// Android's `ShownSendsTest`.
@MainActor
final class ShownSendsTests: XCTestCase {
  func testPendingIdMatchesTheCore() {
    // teamcraft-client-api `pending_message_id`: the first eight bytes, top bit cleared, bit 62 set.
    XCTAssertEqual(ShownSends.pendingId(clientId), String(UInt64(0x0123_4567_89ab_cdef) | ShownSends.pendingIdBit))
    let all = ShownSends.pendingId("ffffffffffffffff0000000000000000")
    XCTAssertEqual(all, String(UInt64(0x7fff_ffff_ffff_ffff) | ShownSends.pendingIdBit))
    XCTAssertTrue(message(all ?? "").isPending)
    XCTAssertNil(ShownSends.pendingId("not hex"))
  }

  func testAShownRowFollowsTheTailUntilTheCoreListsIt() {
    let sends = ShownSends(now: { 1_000 })
    let shown = row(pendingId())
    sends.show(shown)
    let tail = [message("1"), message("2")]
    XCTAssertEqual(ShownSends.merged(tail, sends.all[here]), tail + [shown.message])

    sends.settle(place: here, tail: tail, extras: extrasOf(tail), read: sends.read())
    XCTAssertEqual(sends.all[here], [shown])
    // The core's row, under the same ID, replaces it in place.
    let fromCore = message(shown.message.id, body: "from the core")
    sends.settle(place: here, tail: tail + [fromCore], extras: extrasOf(tail + [fromCore]), read: sends.read())
    XCTAssertNil(sends.all[here])
    XCTAssertEqual(ShownSends.merged(tail + [fromCore], [shown]), tail + [fromCore])
  }

  func testAReadAfterTheCoreTookItDropsTheRowUnderEitherId() {
    let sends = ShownSends(now: { 1_000 })
    let shown = row(pendingId())
    sends.show(shown)
    // A read that began before the core had it keeps the row: its list may lack the message.
    let before = sends.read()
    sends.confirm(place: here, id: shown.message.id)
    sends.settle(place: here, tail: [], extras: [:], read: before)
    XCTAssertEqual(sends.all[here], [shown])
    // The server took it before the next read: the core lists it under the server's ID.
    let fromServer = [message("99")]
    sends.settle(place: here, tail: fromServer, extras: extrasOf(fromServer), read: sends.read())
    XCTAssertNil(sends.all[here])
  }

  func testAListedRowStaysUntilTheCoreHasItsExtras() {
    // The server took the message between the core's two reads: the tail lists the pending ID,
    // the extras name the server's. The row's own quote is drawn meanwhile.
    let sends = ShownSends(now: { 1_000 })
    let id = pendingId()
    let shown = row(id, extras: MessageExtras(shownFor: id, maybeReply: quote))
    sends.show(shown)
    sends.confirm(place: here, id: id)
    sends.settle(place: here, tail: [shown.message], extras: [:], read: sends.read())
    XCTAssertEqual(sends.all[here], [shown])
    XCTAssertEqual(ShownSends.extras(id, core: [:], shown: sends.all[here])?.maybeReply, quote)
    // The next read lists it under the server's ID, with its extras.
    let fromServer = [message("99")]
    sends.settle(place: here, tail: fromServer, extras: extrasOf(fromServer), read: sends.read())
    XCTAssertNil(sends.all[here])
  }

  func testARefusedSendTakesItsRowBack() {
    let sends = ShownSends(now: { 1_000 })
    let shown = row(pendingId())
    sends.show(shown)
    sends.withdraw(place: here, id: shown.message.id)
    XCTAssertNil(sends.all[here])
  }

  func testARowTheCoreNeverListsGoesAfterAWhile() {
    var now: Int64 = 1_000
    let sends = ShownSends(now: { now })
    sends.show(row(pendingId()))
    now += ShownSends.maxShownMs + 1
    sends.settle(place: here, tail: [], extras: [:], read: sends.read())
    XCTAssertNil(sends.all[here])
  }

  func testAThreadReplyShowsInItsThreadOnly() {
    let sends = ShownSends(now: { 1_000 })
    let inThread = ShownSends.Place(conversationId: conversation, maybeThreadId: thread)
    let reply = row(pendingId(), maybeThreadId: thread)
    sends.show(reply)
    XCTAssertEqual(reply.place, inThread)
    XCTAssertNil(sends.all[here])
    // A read of the conversation doesn't list thread replies: it leaves the thread's row alone.
    sends.settle(place: here, tail: [], extras: [:], read: sends.read())
    XCTAssertEqual(sends.all[inThread], [reply])
    let fromCore = [message(reply.message.id, body: "from the core", maybeThreadId: thread)]
    sends.settle(place: inThread, tail: fromCore, extras: extrasOf(fromCore), read: sends.read())
    XCTAssertNil(sends.all[inThread])
  }

  func testAShownRowsExtrasHoldUntilTheCoresArrive() {
    let id = pendingId()
    let shown = row(id, extras: MessageExtras(shownFor: id, maybeReply: quote))
    let older = ["1": MessageExtras(shownFor: "1", sendState: nil)]
    XCTAssertEqual(ShownSends.extras(id, core: older, shown: [shown]), shown.extras)
    XCTAssertEqual(ShownSends.extras("1", core: older, shown: [shown]), older["1"])
    // The core's extras for the same ID win at once.
    let fromCore = MessageExtras(shownFor: id, maybeReply: quote, sendState: "sent")
    XCTAssertEqual(ShownSends.extras(id, core: [id: fromCore], shown: [shown]), fromCore)
    XCTAssertNil(ShownSends.extras(id, core: older, shown: nil))
  }

  func testAReplyShowsTheQuoteOfItsTarget() {
    let target = message("1", body: "the question", authorId: "8")
    let preview = ShownSends.quote(of: ComposerReply(message: target))
    XCTAssertEqual(preview?.maybeMessage, "1")
    XCTAssertEqual(preview?.author, "8")
    XCTAssertEqual(preview?.excerpt, "the question")
    XCTAssertNil(preview?.attachment)
  }

  /// A reply to a picture read back from the core carries the quote's thumbnail by reference (#2674).
  func testAReplyToAPictureShowsItsThumbnail() throws {
    let stored = try XCTUnwrap(
      Wire.decode(
        ReplyPreview.self,
        from: #"{"maybe_message":"1","author":"8","excerpt":"c.jpg","attachment":{"file_id":"4","file_name":"c.jpg","thumbnail":{"key":"ab"}}}"#))
    let reply = try XCTUnwrap(ComposerReply(stored: stored))
    let preview = ShownSends.quote(of: reply)
    XCTAssertEqual(preview?.attachment?.fileId, "4")
    XCTAssertEqual(preview?.attachment?.thumbnail, ThumbnailRef(key: "ab", size: nil))
  }

  func testFilesShowFromTheDraftWithTheirThumbnails() {
    let picture = draftItem("a", "image/jpeg", hasThumbnail: true)
    let document = draftItem("b", "application/pdf")
    let picked = pickedFile(draftId: "a")
    let items = ShownSends.draftItems(picked: [picked], fromDraft: [document], draft: [picture, document])
    XCTAssertEqual(items, [picture, document])
    let file = ShownSends.file(conversationId: conversation, messageId: "5", item: picture)
    XCTAssertEqual(file.transfer.state, "uploading")
    XCTAssertEqual(file.thumbnail, picture.thumbnail)
    XCTAssertEqual(file.message, "5")
  }

  func testFilesTheRowCantDrawYetWaitForTheCore() {
    let picked = pickedFile(draftId: "a")
    // Not in the draft yet, or not attached to it yet.
    XCTAssertNil(ShownSends.draftItems(picked: [picked], fromDraft: [], draft: []))
    XCTAssertNil(ShownSends.draftItems(picked: [pickedFile(draftId: nil)], fromDraft: [], draft: []))
    // A picture or video without its thumbnail: the core's row draws a tile.
    XCTAssertNil(ShownSends.draftItems(picked: [picked], fromDraft: [], draft: [draftItem("a", "image/jpeg")]))
    XCTAssertNil(ShownSends.draftItems(picked: [], fromDraft: [draftItem("v", "video/mp4")], draft: []))
    // A Live Photo's motion comes with the core's row only.
    var live = picked
    live.maybeMotion = PickedMotion(path: "/staged/m", mediaType: "video/mp4", maybeDurationMs: 1_000)
    XCTAssertNil(
      ShownSends.draftItems(picked: [live], fromDraft: [], draft: [draftItem("a", "image/jpeg", hasThumbnail: true)]))
    // No files at all: nothing to wait for.
    XCTAssertEqual(ShownSends.draftItems(picked: [], fromDraft: [], draft: []), [])
  }

  private var quote: ReplyPreview {
    ReplyPreview(maybeMessage: "1", author: "8", excerpt: "the question", attachment: nil)
  }

  private func pendingId() -> String { ShownSends.pendingId(clientId) ?? "" }

  private func message(
    _ id: String, body: String = "hello", authorId: String = "7", maybeThreadId: String? = nil
  ) -> Message {
    Message(
      id: id, conversationId: conversation, authorId: authorId, sentAtMs: 1_000, body: body,
      maybeThreadId: maybeThreadId)
  }

  private func extrasOf(_ tail: [Message]) -> [String: MessageExtras] {
    Dictionary(uniqueKeysWithValues: tail.map { ($0.id, MessageExtras(shownFor: $0.id, sendState: nil)) })
  }

  private func row(_ id: String, maybeThreadId: String? = nil, extras: MessageExtras? = nil) -> ShownSends.Row {
    ShownSends.Row(message: message(id, maybeThreadId: maybeThreadId), extras: extras ?? MessageExtras(shownFor: id))
  }

  private func pickedFile(draftId: String?) -> PickedFile {
    PickedFile(fileName: "a.jpg", mediaType: "image/jpeg", path: "/staged/a", maybeDraftId: draftId)
  }

  private func draftItem(_ id: String, _ mediaType: String, hasThumbnail: Bool = false) -> DraftFileItem {
    let thumbnail = hasThumbnail ? #""thumbnail":{"key":"ab"},"# : ""
    let json =
      #"{"id":""# + id + #"","file_name":"a.file","media_type":""# + mediaType + #"","size_bytes":1234,"#
      + thumbnail + #""state":{"state":"ready"}}"#
    return Wire.decode(DraftFileItem.self, from: json)!
  }
}
