import XCTest

@testable import TeamCraft

private let conversation = "42"
private let clientId = "0123456789abcdef0011223344556677"

/// A plain send shows in the list at once and gives way to the core's row (#2532); the rules of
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
    let shown = message(ShownSends.pendingId(clientId) ?? "")
    sends.show(shown)
    let tail = [message("1"), message("2")]
    XCTAssertEqual(ShownSends.merged(tail, sends.all[conversation]), tail + [shown])

    sends.settle(conversationId: conversation, tail: tail, read: sends.read())
    XCTAssertEqual(sends.all[conversation], [shown])
    // The core's row, under the same ID, replaces it in place.
    let fromCore = message(shown.id, body: "from the core")
    sends.settle(conversationId: conversation, tail: tail + [fromCore], read: sends.read())
    XCTAssertNil(sends.all[conversation])
    XCTAssertEqual(ShownSends.merged(tail + [fromCore], [shown]), tail + [fromCore])
  }

  func testAReadAfterTheCoreTookItDropsTheRowUnderEitherId() {
    let sends = ShownSends(now: { 1_000 })
    let shown = message(ShownSends.pendingId(clientId) ?? "")
    sends.show(shown)
    // A read that began before the core had it keeps the row: its list may lack the message.
    let before = sends.read()
    sends.confirm(conversationId: conversation, id: shown.id)
    sends.settle(conversationId: conversation, tail: [], read: before)
    XCTAssertEqual(sends.all[conversation], [shown])
    // The server took it before the next read: the core lists it under the server's ID.
    sends.settle(conversationId: conversation, tail: [message("99")], read: sends.read())
    XCTAssertNil(sends.all[conversation])
  }

  func testARefusedSendTakesItsRowBack() {
    let sends = ShownSends(now: { 1_000 })
    let shown = message(ShownSends.pendingId(clientId) ?? "")
    sends.show(shown)
    sends.withdraw(conversationId: conversation, id: shown.id)
    XCTAssertNil(sends.all[conversation])
  }

  func testARowTheCoreNeverListsGoesAfterAWhile() {
    var now: Int64 = 1_000
    let sends = ShownSends(now: { now })
    sends.show(message(ShownSends.pendingId(clientId) ?? ""))
    now += ShownSends.maxShownMs + 1
    sends.settle(conversationId: conversation, tail: [], read: sends.read())
    XCTAssertNil(sends.all[conversation])
  }

  private func message(_ id: String, body: String = "hello") -> Message {
    Message(id: id, conversationId: conversation, authorId: "7", sentAtMs: 1_000, body: body)
  }
}
